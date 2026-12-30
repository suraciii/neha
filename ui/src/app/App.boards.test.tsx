// Standalone Boards in the browser client: the roster lists them, each opens
// as its own container with Tasks, Canvas, and Library, and its Grants,
// archive state, and search result never borrow a Chat or Group surface.

import { fireEvent, waitFor, within } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import type {
  Approval,
  BoardTaskOutcome,
  BoardView,
  Message,
  QuestionView,
  TaskView,
  ThreadSummary,
} from "@/shared/api";
import { MAX_FILE_BYTES, ProtocolError } from "@/shared/api";
import { ApiError, api } from "@/shared/http";
import { t } from "@/shared/i18n";
import { FakeCommands, fileOf, pageOf, space } from "@/test/fakeSpace";
import {
  button,
  desktop,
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
import { chooseWorkspace, workspaceTrigger } from "@/test/workspace";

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

function taskOutcome(overrides: Partial<BoardTaskOutcome> = {}): BoardTaskOutcome {
  return {
    board: "board1",
    board_name: "Launch Board",
    task: "t1",
    thread: "m1",
    title: "Prep launch",
    state: "completed",
    result_hint: "Done",
    files: [],
    pages: [],
    at: "2026-01-01T09:00:00.000Z",
    seq: "10",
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
  await waitFor(() => expect(view.container.querySelector(".board-lanes__card")).toBeTruthy());
  flush(() => fireEvent.click(element(view, ".board-lanes__card")));
  await waitFor(() => expect(element(view, ".task-dialog__title")).toBeTruthy());
  return view;
}

// The one Task card lives in a portal on document.body.
function taskDialog(): HTMLElement {
  const dialog = document.querySelector<HTMLElement>(".task-dialog");
  if (!dialog) throw new Error("no Task card in the document");
  return dialog;
}

async function taskMenuAction(action: string): Promise<void> {
  const more = document.querySelector<HTMLButtonElement>(".task-dialog__more");
  if (!more) throw new Error("no More control on the Task card");
  flush(() => fireEvent.click(more));
  const item = await waitFor(() => {
    const found = document.querySelector<HTMLButtonElement>(`[data-task-action="${action}"]`);
    if (!found) throw new Error(`no ${action} action in the Task card menu`);
    return found;
  });
  flush(() => fireEvent.click(item));
  await waitFor(() => expect(document.querySelector(".task-dialog__menu")).toBeNull());
}

function closeTaskCard(): void {
  const close = document.querySelector<HTMLButtonElement>(".task-dialog__close");
  if (!close) throw new Error("no Close control on the Task card");
  flush(() => fireEvent.click(close));
}

// Opens one Board from the roster row the roster names.
async function openBoard(name = "Launch Board"): Promise<View> {
  const view = renderApp();
  await waitFor(() => expect(rosterRow(view, name)).toBeTruthy());
  flush(() => fireEvent.click(rosterRow(view, name)));
  await waitFor(() => expect(element(view, ".board-view .board-scope__label")).toBeTruthy());
  return view;
}

function tab(view: View, label: string): HTMLButtonElement {
  const found = [
    ...view.container.querySelectorAll<HTMLButtonElement>(".board-view__tabs button"),
  ].find((known) => known.textContent?.trim() === label);
  if (!found) throw new Error(`no ${label} Board tab`);
  return found;
}

// Opens the Board head's More menu; the caller names the control it picks.
async function openBoardMore(view: View): Promise<HTMLElement> {
  const trigger = element<HTMLButtonElement>(view, ".board-view .page__actions .board-head__more");
  flush(() => fireEvent.click(trigger));
  return waitFor(() => {
    const id = trigger.getAttribute("aria-controls");
    const menu = id === null ? null : document.getElementById(id);
    if (!menu) throw new Error("no Board More menu");
    return menu;
  });
}

// Opens the Board head's More menu and picks its waiting requests.
async function boardRequestAction(view: View): Promise<void> {
  const menu = await openBoardMore(view);
  const request = within(menu).getByRole("menuitem", { name: /waiting on you/i });
  flush(() => fireEvent.click(request));
}

// Opens the Board head's More menu and picks one of its lifecycle actions.
async function boardAction(view: View, label: string): Promise<void> {
  const menu = await openBoardMore(view);
  const item = [...menu.querySelectorAll<HTMLButtonElement>('[role="menuitem"]')].find(
    (known) => known.textContent?.trim() === label,
  );
  if (!item) throw new Error(`no ${label} Board action`);
  flush(() => fireEvent.click(item));
  await waitFor(() => expect(menu.isConnected).toBe(false));
}

function boardRowMenuLabels(panel: HTMLElement): string[] {
  return [...panel.querySelectorAll<HTMLElement>('[role="menuitem"]')].map(
    (item) => item.textContent?.trim() ?? "",
  );
}

function rosterBoardMenu(view: View, id = "board1"): HTMLElement {
  const panel = view.baseElement.querySelector<HTMLElement>(`[data-board-menu-panel="${id}"]`);
  if (!panel) throw new Error(`no Board row menu for ${id}`);
  return panel;
}

describe("a standalone Board", () => {
  it("opens as its own container, not as a Chat or Group", async () => {
    mobile();
    space.boards = [boardFixture()];
    const view = renderApp();
    await waitFor(() => expect(rosterRow(view, "Launch Board")).toBeTruthy());

    flush(() => fireEvent.click(rosterRow(view, "Launch Board")));
    await waitFor(() => expect(element(view, ".board-view .board-scope__label")).toBeTruthy());
    expect(element(view, ".board-view .board-scope__label").textContent).toBe("Launch Board");
    // The Board is a step of the phone's history, so its system Back leaves
    // the Board instead of the app.
    expect(history.state?.view).toBe("board");
    expect(history.state?.board).toBe("board1");
    expect(view.container.querySelector(".chat__name--group")).toBeNull();
    expect(tab(view, "Tasks")).toBeTruthy();
    expect(tab(view, "Canvas")).toBeTruthy();
    expect(tab(view, "Library")).toBeTruthy();

    // The Board's own notification scope is the switch in its More menu.
    const menu = await openBoardMore(view);
    const notifications = menu.querySelector<HTMLButtonElement>("[data-board-menu-notifications]");
    expect(notifications?.getAttribute("role")).toBe("menuitemcheckbox");
    expect(notifications?.getAttribute("aria-checked")).toBe("true");
    flush(() => fireEvent.click(notifications!));
    await waitFor(() =>
      expect(space.notificationMutes).toContainEqual({
        scope: { kind: "board", board: "board1" },
        muted: true,
      }),
    );
    // The switch flips in place and stays in the open menu.
    await waitFor(() => expect(notifications?.getAttribute("aria-checked")).toBe("false"));
    flush(() => fireEvent.keyDown(document, { key: "Escape" }));
    await waitFor(() => expect(menu.isConnected).toBe(false));

    // Back leaves the Board for the Chats view it was opened from.
    const back = element<HTMLButtonElement>(view, ".board-view .page__back");
    flush(() => fireEvent.click(back));
    await waitFor(() => expect(element(view, ".select-chat")).toBeTruthy());
    expect(view.container.querySelector(".board-view")).toBeNull();
  });

  it("archives a Board from its roster row menu in place and keeps the Chat", async () => {
    space.boards = [boardFixture()];
    const view = await openChat();
    await waitFor(() => expect(rosterRow(view, "Launch Board")).toBeTruthy());
    // One open menu at a time: opening a Board row puts a Bot menu away.
    flush(() =>
      fireEvent.contextMenu(rosterRow(view, space.bot.name), {
        button: 2,
        clientX: 40,
        clientY: 40,
      }),
    );
    await waitFor(() =>
      expect(view.baseElement.querySelector("[data-bot-menu-panel]")).toBeTruthy(),
    );
    const boardRow = rosterRow(view, "Launch Board");
    flush(() => fireEvent.contextMenu(boardRow, { button: 2, clientX: 120, clientY: 140 }));
    await waitFor(() => expect(rosterBoardMenu(view)).toBeTruthy());
    expect(view.baseElement.querySelector("[data-bot-menu-panel]")).toBeNull();
    const panel = rosterBoardMenu(view);
    expect(boardRowMenuLabels(panel)).toEqual([
      "Share",
      "Board settings",
      "Mute notifications",
      "Archive",
      "Delete Board",
    ]);
    const danger = panel.querySelector<HTMLButtonElement>('[data-board-action="delete"]');
    expect(danger?.classList.contains("action-menu__item--danger")).toBe(true);
    expect(danger?.previousElementSibling?.tagName).toBe("HR");

    flush(() => fireEvent.click(element(view, '[data-board-action="archive"]')));
    const dialog = element<HTMLElement>(view, ".board-confirm");
    expect(dialog.textContent).toContain("Archive Launch Board?");
    flush(() => fireEvent.click(dialog.querySelector<HTMLButtonElement>(".btn--primary")!));
    await waitFor(() =>
      expect(space.boardArchives.at(-1)).toEqual({ board: "board1", archived: true }),
    );
    await waitFor(() => expect(view.baseElement.querySelector(".board-confirm")).toBeNull());
    expect(element(view, ".chat__name-text").textContent).toBe(space.bot.name);
    await waitFor(() =>
      expect(view.container.querySelector('[data-board-row="board1"]')).toBeNull(),
    );
  });

  it("restores an archived Board from its roster row without a confirmation", async () => {
    space.boards = [boardFixture({ archived: true })];
    const view = renderApp();
    await waitFor(() =>
      expect(view.container.querySelector(".roster__boards-filter")).toBeTruthy(),
    );
    const archivedButton = [
      ...view.container.querySelectorAll<HTMLButtonElement>(".roster__boards-filter button"),
    ].find((known) => known.textContent?.trim() === "Archived");
    if (!archivedButton) throw new Error("no archived Boards filter");
    flush(() => fireEvent.click(archivedButton));
    await waitFor(() => expect(rosterRow(view, "Launch Board")).toBeTruthy());
    flush(() =>
      fireEvent.contextMenu(rosterRow(view, "Launch Board"), {
        button: 2,
        clientX: 100,
        clientY: 100,
      }),
    );
    await waitFor(() => expect(rosterBoardMenu(view)).toBeTruthy());
    const panel = rosterBoardMenu(view);
    expect(boardRowMenuLabels(panel)).toEqual([
      "Share",
      "Board settings",
      "Mute notifications",
      "Restore",
      "Delete Board",
    ]);
    expect(panel.querySelector('[data-board-action="archive"]')).toBeNull();
    flush(() => fireEvent.click(element(view, '[data-board-action="restore"]')));
    await waitFor(() =>
      expect(space.boardArchives.at(-1)).toEqual({ board: "board1", archived: false }),
    );
    await waitFor(() =>
      expect(view.baseElement.querySelector('[data-board-menu-panel="board1"]')).toBeNull(),
    );
    await waitFor(() =>
      expect(view.container.querySelector('[data-board-row="board1"]')).toBeTruthy(),
    );
  });

  it("offers Board information to a reader who cannot manage the Board", async () => {
    space.boards = [
      boardFixture({
        owner: "u2",
        members: [{ member: { kind: "user", id: "u1" }, role: "read" }],
      }),
    ];
    const view = renderApp();
    await waitFor(() => expect(rosterRow(view, "Launch Board")).toBeTruthy());
    flush(() => fireEvent.contextMenu(rosterRow(view, "Launch Board"), { button: 2 }));
    await waitFor(() => expect(rosterBoardMenu(view)).toBeTruthy());
    const panel = rosterBoardMenu(view);
    expect(boardRowMenuLabels(panel)).toEqual(["Board information", "Mute notifications"]);
    flush(() => fireEvent.click(element(view, '[data-board-action="info"]')));
    await waitFor(() => expect(document.querySelector(".board-view__info")).toBeTruthy());
    expect(document.querySelector(".board-view__info")?.textContent).toContain("Launch Board");
    expect(document.querySelector(".board-settings")).toBeNull();
  });

  it("deletes the open Board from its roster row and leaves the Board safely", async () => {
    space.boards = [boardFixture()];
    const view = await openBoard();
    flush(() =>
      fireEvent.contextMenu(rosterRow(view, "Launch Board"), {
        button: 2,
        clientX: 80,
        clientY: 80,
      }),
    );
    await waitFor(() => expect(rosterBoardMenu(view)).toBeTruthy());
    flush(() => fireEvent.click(element(view, '[data-board-action="delete"]')));
    const dialog = element<HTMLElement>(view, ".board-confirm");
    expect(dialog.textContent).toContain("Delete Launch Board?");
    flush(() => fireEvent.click(dialog.querySelector<HTMLButtonElement>(".btn--danger")!));
    await waitFor(() => expect(space.boardDeletes).toEqual(["board1"]));
    await waitFor(() => expect(view.container.querySelector(".board-view")).toBeNull());
    expect(view.container.querySelector(".chat, .select-chat")).toBeTruthy();
    expect(view.container.querySelector('[data-board-row="board1"]')).toBeNull();
  });

  it("mutes a Board from its roster row and keeps a refusal inline", async () => {
    space.boards = [boardFixture()];
    const view = await openChat();
    await waitFor(() => expect(rosterRow(view, "Launch Board")).toBeTruthy());
    const open = async () => {
      flush(() =>
        fireEvent.contextMenu(rosterRow(view, "Launch Board"), {
          button: 2,
          clientX: 100,
          clientY: 100,
        }),
      );
      await waitFor(() => expect(rosterBoardMenu(view)).toBeTruthy());
    };
    await open();
    flush(() => fireEvent.click(element(view, '[data-board-action="mute"]')));
    await waitFor(() =>
      expect(space.notificationMutes).toContainEqual({
        scope: { kind: "board", board: "board1" },
        muted: true,
      }),
    );
    await waitFor(() =>
      expect(view.baseElement.querySelector('[data-board-menu-panel="board1"]')).toBeNull(),
    );

    space.refuse.notification_mute = new Error("the Space said no");
    await open();
    await Promise.resolve();
    await Promise.resolve();
    const refused = element<HTMLButtonElement>(view, '[data-board-action="mute"]');
    flush(() => refused.focus());
    flush(() => fireEvent.click(refused));
    await waitFor(() =>
      expect(element(view, '[data-board-menu-panel="board1"] [role="alert"]')).toBeTruthy(),
    );
    expect(rosterBoardMenu(view).textContent).toContain("Unmute notifications");
    expect(document.activeElement).toBe(refused);
  });

  it("refreshes the open Board when its roster row archives it", async () => {
    space.boards = [boardFixture()];
    const view = await openBoard();
    flush(() =>
      fireEvent.contextMenu(rosterRow(view, "Launch Board"), {
        button: 2,
        clientX: 80,
        clientY: 80,
      }),
    );
    await waitFor(() => expect(rosterBoardMenu(view)).toBeTruthy());
    flush(() => fireEvent.click(element(view, '[data-board-action="archive"]')));
    const dialog = element<HTMLElement>(view, ".board-confirm");
    flush(() => fireEvent.click(dialog.querySelector<HTMLButtonElement>(".btn--primary")!));
    await waitFor(() =>
      expect(space.boardArchives.at(-1)).toEqual({ board: "board1", archived: true }),
    );
    await waitFor(() =>
      expect(view.container.querySelector(".board-view__note")?.textContent).toContain("archived"),
    );
    expect(element(view, ".board-view .board-scope__label").textContent).toBe("Launch Board");
  });

  it("opens the shell's Board settings sheet from the roster row without leaving the Chat", async () => {
    space.boards = [boardFixture()];
    const view = await openChat();
    await waitFor(() => expect(rosterRow(view, "Launch Board")).toBeTruthy());
    flush(() => fireEvent.click(element<HTMLButtonElement>(view, '[data-board-menu="board1"]')));
    await waitFor(() => expect(rosterBoardMenu(view)).toBeTruthy());
    flush(() => fireEvent.click(element(view, '[data-board-action="settings"]')));
    await waitFor(() => expect(document.querySelector(".board-settings")).toBeTruthy());
    expect(element(view, ".chat__name-text").textContent).toBe(space.bot.name);
    const close = document.querySelector<HTMLButtonElement>(".board-settings .dialog__close");
    if (!close) throw new Error("no close control on Board settings");
    flush(() => fireEvent.click(close));
    await waitFor(() => expect(document.querySelector(".board-settings")).toBeNull());
  });

  it("opens Tasks in working lanes, filters them, creates one, and replies in its Thread", async () => {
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

    await waitFor(() =>
      expect(view.container.querySelectorAll(".board-lanes__card")).toHaveLength(2),
    );
    const laneTitles = [...view.container.querySelectorAll(".board-lanes__lane-title")].map(
      (known) => known.textContent ?? "",
    );
    expect(laneTitles.some((title) => title.includes("To start"))).toBe(true);
    expect(laneTitles.some((title) => title.includes("Needs attention"))).toBe(true);
    // A ready Task says it can be claimed; a blocked one says what it waits for.
    expect(
      element(view, '.board-lanes__lane[data-lane="todo"] .board-lanes__why').textContent,
    ).toContain("Ready to claim");
    expect(
      element(view, '.board-lanes__lane[data-lane="attention"] .board-lanes__why').textContent,
    ).toContain("Waiting for a reply");

    // The one filter entry narrows by label without sending a command.
    flush(() => fireEvent.click(element(view, ".board-lanes__filter-toggle")));
    await waitFor(() =>
      expect(view.container.querySelector(".board-lanes__filter-panel")).toBeTruthy(),
    );
    // The filter panel and its summary belong to the fixed head above the
    // scrolling lanes, not to the list the lanes scroll inside.
    expect(
      view.container
        .querySelector(".board-view__body")
        ?.contains(view.container.querySelector(".board-lanes__filter-panel")!),
    ).toBe(false);
    const design = [...view.container.querySelectorAll<HTMLButtonElement>(".chip")].find(
      (known) => known.textContent?.trim() === "design",
    );
    flush(() => fireEvent.click(design!));
    await waitFor(() =>
      expect(view.container.querySelectorAll(".board-lanes__card")).toHaveLength(1),
    );
    expect(element(view, ".board-lanes__card-name").textContent).toBe("Prep launch");
    expect(element(view, ".board-lanes__filter-toggle").getAttribute("aria-label")).toBe(
      "Filtered",
    );

    // Opening the Task shows its card above the Board's lanes and filter.
    flush(() => fireEvent.click(element(view, ".board-lanes__card")));
    await waitFor(() => expect(taskDialog()).toBeTruthy());
    expect(element(view, ".task-dialog__title").textContent).toBe("Prep launch");
    await waitFor(() => expect(element(view, ".task-dialog__input")).toBeTruthy());
    const reply = element<HTMLTextAreaElement>(view, ".task-dialog__input");
    flush(() => fireEvent.input(reply, { target: { value: "On it" } }));
    flush(() => fireEvent.click(element(view, ".task-dialog__send")));
    await waitFor(() =>
      expect(space.sent.at(-1)).toEqual(
        expect.objectContaining({ chat: "board1", text: "On it", reply_to: "m1" }),
      ),
    );
    await waitFor(() => expect(taskDialog().textContent).toContain("On it"));

    // Closing returns to the Task list, where a new Task is one form away.
    closeTaskCard();
    await waitFor(() => expect(document.querySelector(".task-dialog")).toBeNull());
    await waitFor(() => expect(view.container.querySelector(".board-lanes")).toBeTruthy());
    // The narrowing survives the Thread, and focus returns to the Task.
    expect(element(view, ".board-lanes__filter-toggle").getAttribute("aria-label")).toBe(
      "Filtered",
    );
    await waitFor(() => expect(document.activeElement).toBe(element(view, ".board-lanes__card")));

    // The collapsed filter keeps its choice, across tabs too, until Clear.
    expect(view.container.querySelector(".board-lanes__filter-panel")).toBeNull();
    const activeSummary = view.container.querySelector(".task-filter__open");
    expect(activeSummary?.textContent).toContain("design");
    expect(activeSummary?.textContent).toContain("1 shown");
    expect(view.container.querySelector(".board-view__body")?.contains(activeSummary)).toBe(false);
    flush(() => fireEvent.click(tab(view, "Canvas")));
    await waitFor(() => expect(element(view, ".board-canvas")).toBeTruthy());
    expect(view.container.querySelector(".task-filter")).toBeNull();
    flush(() => fireEvent.click(tab(view, "Tasks")));
    await waitFor(() =>
      expect(view.container.querySelectorAll(".board-lanes__card")).toHaveLength(1),
    );
    expect(element(view, ".board-lanes__filter-toggle").getAttribute("aria-label")).toBe(
      "Filtered",
    );
    expect(view.container.querySelector(".task-filter__open")?.textContent).toContain("design");
    flush(() => fireEvent.click(element(view, ".board-lanes__filter-toggle")));
    await waitFor(() =>
      expect(view.container.querySelector(".board-lanes__filter-panel")).toBeTruthy(),
    );
    flush(() => fireEvent.click(button(view, "Clear filters")));
    await waitFor(() =>
      expect(view.container.querySelectorAll(".board-lanes__card")).toHaveLength(2),
    );
    expect(element(view, ".board-lanes__filter-toggle").getAttribute("aria-label")).toBe("Filter");
    expect(document.activeElement).toBe(element(view, ".board-lanes__filter-panel .chip"));
    flush(() => fireEvent.click(button(view, "New Task")));
    const form = await waitFor(() => {
      const found = document.querySelector<HTMLElement>(".task-form");
      if (!found) throw new Error("no Task form");
      return found;
    });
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

  it("groups every Task state into one lane and folds canceled work below", async () => {
    space.extraBots = [space.otherBot];
    space.boards = [boardFixture()];
    const titles = [
      "Plan A",
      "Plan B",
      "Plan C",
      "Plan D",
      "Plan E",
      "Plan F",
      "Plan G",
      "Plan H",
      "Plan I",
    ];
    space.groupMessages = titles.map((title, index) => messageFixture(`m${index + 1}`, title));
    space.groupThreads = space.groupMessages.map(threadFixture);
    space.tasks = [
      taskFixture("t1", "m1", "waiting", { needs: ["t2"] }),
      taskFixture("t2", "m2", "ready"),
      taskFixture("t3", "m3", "claimed", { claimed_by: "b2" }),
      taskFixture("t4", "m4", "blocked"),
      taskFixture("t5", "m5", "failed"),
      taskFixture("t6", "m6", "completed", { assignee: "b404" }),
      taskFixture("t8", "m8", "waiting", { needs: ["t2", "t3"] }),
      taskFixture("t9", "m9", "waiting", { needs: ["gone"] }),
      taskFixture("t7", "m7", "canceled", { tags: ["scope"] }),
    ];
    const view = await openBoard();
    await waitFor(() =>
      expect(view.container.querySelectorAll(".board-lanes__card")).toHaveLength(9),
    );

    // Four working lanes count their states; canceled work never joins Done.
    const countOf = (lane: string) =>
      element(view, `.board-lanes__lane[data-lane="${lane}"] .board-lanes__count`).textContent;
    expect(countOf("todo")).toBe("4");
    expect(countOf("doing")).toBe("1");
    expect(countOf("attention")).toBe("2");
    expect(countOf("done")).toBe("1");

    // A waiting card names its one unfinished prerequisite.
    expect(element(view, '[data-task="t1"] .board-lanes__why').textContent).toContain("Plan B");
    // The working Bot leads the assignment, and no percentage is invented.
    expect(element(view, '[data-task="t3"] .board-lanes__person').textContent).toContain("Quill");
    expect(element(view, '[data-task="t3"] .board-lanes__card-copy').textContent).not.toContain(
      "%",
    );
    // A blocked Run and a failed one read differently.
    expect(element(view, '[data-task="t4"] .board-lanes__why').textContent).toContain(
      "Waiting for a reply",
    );
    expect(element(view, '[data-task="t5"] .board-lanes__why').textContent).toContain("Run failed");
    // Several open prerequisites are counted; one the page cannot read stays unnamed.
    expect(element(view, '[data-task="t8"] .board-lanes__why').textContent).toContain(
      "Waiting on 2 prerequisites",
    );
    expect(element(view, '[data-task="t9"] .board-lanes__why').textContent).toBe(
      "Waiting on prerequisites",
    );
    // An assignee this page cannot resolve is named neutrally, never by ID.
    expect(element(view, '[data-task="t6"] .board-lanes__person').textContent).toBe(
      "Bot unavailable",
    );
    expect(view.container.textContent).not.toContain("b404");

    // Canceled stays folded until it is the only work the filter leaves.
    expect(element<HTMLDetailsElement>(view, ".board-lanes__canceled").open).toBe(false);
    const askedBefore = space.asked.length;
    flush(() => fireEvent.click(element(view, ".board-lanes__filter-toggle")));
    const scope = [...view.container.querySelectorAll<HTMLButtonElement>(".chip")].find(
      (known) => known.textContent?.trim() === "scope",
    );
    flush(() => fireEvent.click(scope!));
    await waitFor(() =>
      expect(view.container.querySelectorAll(".board-lanes__card")).toHaveLength(1),
    );
    expect(element<HTMLDetailsElement>(view, ".board-lanes__canceled").open).toBe(true);
    expect(element(view, '[data-task="t7"]')).toBeTruthy();
    // Filtering is a browser narrowing: it asks the Space for nothing.
    expect(space.asked.length).toBe(askedBefore);
  });

  it("stacks the lanes on a phone, opens the head menu, and returns focus to the Task", async () => {
    mobile();
    space.boards = [boardFixture()];
    space.groupMessages = [
      messageFixture("m1", "Prep launch"),
      messageFixture("m2", "Wait on budget"),
    ];
    space.groupThreads = space.groupMessages.map(threadFixture);
    space.tasks = [taskFixture("t1", "m1", "ready"), taskFixture("t2", "m2", "blocked")];
    const view = await openBoard();
    await waitFor(() =>
      expect(view.container.querySelectorAll(".board-lanes__card")).toHaveLength(2),
    );

    // Needs attention leads, the rest follow, and empty groups are left out.
    expect(
      [...view.container.querySelectorAll(".board-lanes__lane")].map((lane) =>
        lane.getAttribute("data-lane"),
      ),
    ).toEqual(["attention", "todo"]);

    element<HTMLDivElement>(view, ".board-view__body").scrollTop = 180;
    flush(() =>
      fireEvent.click(
        [...view.container.querySelectorAll<HTMLButtonElement>(".board-lanes__card")].find((card) =>
          card.textContent?.includes("Prep launch"),
        )!,
      ),
    );
    await waitFor(() =>
      expect(element(view, ".task-dialog__title").textContent).toBe("Prep launch"),
    );

    // The card carries its state, owner, and one More menu on a phone.
    const dialog = taskDialog();
    expect(dialog.querySelector(".state-pill")?.textContent).toContain("Ready");
    expect(dialog.querySelector(".task-dialog__meta")?.textContent ?? "").toContain("Owned by");
    const more = dialog.querySelector<HTMLButtonElement>(".task-dialog__more");
    if (!more) throw new Error("no More control on the Task card");
    flush(() => fireEvent.click(more));
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeTruthy());
    const edit = document.querySelector<HTMLButtonElement>('[data-task-action="edit"]');
    flush(() => fireEvent.click(edit!));
    await waitFor(() => expect(document.querySelector(".task-form")).toBeTruthy());
    flush(() => fireEvent.click(button(view, "Cancel")));
    await waitFor(() => expect(document.querySelector(".task-form")).toBeNull());

    // Closing restores the stacked list and the card the reader came from.
    closeTaskCard();
    await waitFor(() => expect(document.querySelector(".task-dialog")).toBeNull());
    await waitFor(() => expect(view.container.querySelector(".board-lanes")).toBeTruthy());
    await waitFor(() =>
      expect(element<HTMLDivElement>(view, ".board-view__body").scrollTop).toBe(180),
    );
    await waitFor(() =>
      expect(document.activeElement).toBe(
        [...view.container.querySelectorAll<HTMLButtonElement>(".board-lanes__card")].find((card) =>
          card.textContent?.includes("Prep launch"),
        ),
      ),
    );

    // Browser Back closes the same Thread route and keeps the list position.
    element<HTMLDivElement>(view, ".board-view__body").scrollTop = 140;
    flush(() =>
      fireEvent.click(
        [...view.container.querySelectorAll<HTMLButtonElement>(".board-lanes__card")].find((card) =>
          card.textContent?.includes("Prep launch"),
        )!,
      ),
    );
    await waitFor(() => expect(taskDialog()).toBeTruthy());
    history.back();
    await waitFor(() => expect(document.querySelector(".task-dialog")).toBeNull());
    await waitFor(() => expect(view.container.querySelector(".board-lanes")).toBeTruthy());
    await waitFor(() =>
      expect(element<HTMLDivElement>(view, ".board-view__body").scrollTop).toBe(140),
    );
  });

  it("returns focus to the list when the Task moved into the folded Canceled section", async () => {
    space.boards = [boardFixture()];
    space.groupMessages = [
      messageFixture("m1", "Prep launch"),
      messageFixture("m2", "Keep me visible"),
    ];
    space.groupThreads = space.groupMessages.map(threadFixture);
    space.tasks = [taskFixture("t1", "m1", "ready"), taskFixture("t2", "m2", "ready")];
    const view = await openBoard();
    await waitFor(() =>
      expect(view.container.querySelectorAll(".board-lanes__card")).toHaveLength(2),
    );
    flush(() =>
      fireEvent.click(
        [...view.container.querySelectorAll<HTMLButtonElement>(".board-lanes__card")].find((card) =>
          card.textContent?.includes("Prep launch"),
        )!,
      ),
    );
    await waitFor(() => expect(taskDialog()).toBeTruthy());
    await taskMenuAction("cancel");
    const cancelConfirm = await waitFor(() => {
      const found = document.querySelector<HTMLButtonElement>(
        ".task-dialog__confirm .inline-confirm .btn--danger",
      );
      if (!found) throw new Error("no cancel confirmation");
      return found;
    });
    flush(() => fireEvent.click(cancelConfirm));
    await waitFor(() => expect(space.taskCancels).toContain("t1"));

    closeTaskCard();
    await waitFor(() => expect(document.querySelector(".task-dialog")).toBeNull());
    await waitFor(() => expect(view.container.querySelector(".board-lanes")).toBeTruthy());
    // The canceled Task is folded out of sight, so the list takes focus back.
    await waitFor(() =>
      expect(view.container.querySelector(".board-lanes__canceled")).toBeTruthy(),
    );
    expect(element<HTMLDetailsElement>(view, ".board-lanes__canceled").open).toBe(false);
    await waitFor(() => expect(document.activeElement).toBe(element(view, ".board-lanes")));
  });

  it("closes the Thread at once without asking for the Task list again", async () => {
    space.boards = [boardFixture()];
    space.groupMessages = [messageFixture("m1", "Prep launch")];
    space.groupThreads = space.groupMessages.map(threadFixture);
    space.tasks = [taskFixture("t1", "m1", "ready")];
    const view = await openBoard();
    await waitFor(() =>
      expect(view.container.querySelectorAll(".board-lanes__card")).toHaveLength(1),
    );
    flush(() => fireEvent.click(element(view, ".board-lanes__card")));
    await waitFor(() => expect(element(view, ".task-dialog__input")).toBeTruthy());
    const lists = space.asked.filter((name) => name === "task_list").length;

    closeTaskCard();
    await waitFor(() => expect(document.querySelector(".task-dialog")).toBeNull());
    await waitFor(() => expect(view.container.querySelector(".board-lanes")).toBeTruthy());
    await drain();
    // Back shows the cached lanes immediately; no Task-list read stands in
    // front of the reader, so a refused read cannot hide them either.
    expect(space.asked.filter((name) => name === "task_list")).toHaveLength(lists);
  });

  it("lays the lanes out by the Board's content width, not the window", async () => {
    mobile();
    // The threshold is the available lane width: 880px still holds four
    // columns, while 879px switches the same window to the stacked reading.
    let width = 880;
    const originalRect = HTMLElement.prototype.getBoundingClientRect;
    HTMLElement.prototype.getBoundingClientRect = function () {
      const rect = originalRect.call(this);
      if (this.classList?.contains("board-lanes")) return { ...rect, width } as DOMRect;
      return rect;
    };
    try {
      space.boards = [boardFixture()];
      space.groupMessages = [
        messageFixture("m1", "Prep launch"),
        messageFixture("m2", "Wait on budget"),
      ];
      space.groupThreads = space.groupMessages.map(threadFixture);
      space.tasks = [taskFixture("t1", "m1", "ready"), taskFixture("t2", "m2", "ready")];
      const view = await openBoard();
      await waitFor(() =>
        expect(view.container.querySelectorAll(".board-lanes__card")).toHaveLength(2),
      );
      const laneOrder = () =>
        [...view.container.querySelectorAll(".board-lanes__lane")].map((lane) =>
          lane.getAttribute("data-lane"),
        );
      // A phone window still has room for four columns while the Board does.
      expect(laneOrder()).toEqual(["todo", "doing", "attention", "done"]);

      // The same phone window stacks the lanes once the Board itself narrows
      // one pixel below the threshold.
      width = 879;
      const narrow = await openBoard();
      await waitFor(() =>
        expect(narrow.container.querySelectorAll(".board-lanes__card")).toHaveLength(2),
      );
      expect(
        [...narrow.container.querySelectorAll(".board-lanes__lane")].map((lane) =>
          lane.getAttribute("data-lane"),
        ),
      ).toEqual(["todo"]);
    } finally {
      HTMLElement.prototype.getBoundingClientRect = originalRect;
    }
  });

  it("keeps a neutral Task title while its Thread preview is unreadable", async () => {
    space.boards = [boardFixture()];
    space.groupMessages = [messageFixture("m1", "Prep launch")];
    // The Thread list cannot name the Task; neither the lane nor the Thread may
    // fall back to the internal Task ID.
    space.groupThreads = [];
    space.tasks = [taskFixture("t1", "m1", "ready")];
    const view = await openBoard();
    await waitFor(() =>
      expect(view.container.querySelectorAll(".board-lanes__card")).toHaveLength(1),
    );
    expect(element(view, ".board-lanes__card-name").textContent).toBe("Untitled Task");
    expect(element(view, ".board-lanes__card").textContent).not.toContain("t1");

    flush(() => fireEvent.click(element(view, ".board-lanes__card")));
    await waitFor(() =>
      expect(element(view, ".task-dialog__title").textContent).toBe("Untitled Task"),
    );
  });

  it("shows only a reliable one-line attachment hint on a Task card", async () => {
    space.boards = [boardFixture()];
    const withImage = messageFixture("m1", "Design the timer");
    const withMissing = messageFixture("m2", "Write release notes");
    const imageThread = threadFixture(withImage);
    imageThread.thread.latest = {
      author: withImage.author,
      preview: "Attached the timer artwork",
      card: null,
      file: "f1",
      at: withImage.at,
      seq: withImage.seq,
    };
    const missingThread = threadFixture(withMissing);
    missingThread.thread.latest = {
      author: withMissing.author,
      preview: "Attached notes",
      card: null,
      file: "missing-file",
      at: withMissing.at,
      seq: withMissing.seq,
    };
    space.groupMessages = [withImage, withMissing];
    space.groupThreads = [imageThread, missingThread];
    space.files = [
      fileOf({
        id: "f1",
        chat: "board1",
        name: "timer-artwork.png",
        media_type: "image/png",
      }),
    ];
    space.tasks = [taskFixture("t1", "m1", "completed"), taskFixture("t2", "m2", "completed")];
    const view = await openBoard();
    await waitFor(() =>
      expect(element(view, '[data-task="t1"] .board-lanes__attachment').textContent).toContain(
        "timer-artwork.png",
      ),
    );
    expect(
      element(view, '[data-task="t1"] .board-lanes__attachment').querySelector("img"),
    ).toBeNull();
    expect(view.container.querySelector('[data-task="t2"] .board-lanes__attachment')).toBeNull();
  });

  it("keeps same-named assignees apart in the lanes, its filter, and the Thread", async () => {
    // A second Bot called "Scout" on another Chat is the only thing telling the
    // two assignments apart before the list, the filter, and the Thread show it.
    space.extraBots = [{ ...space.otherBot, id: "b5", name: "Scout", chat: "h5" }];
    space.boards = [boardFixture()];
    space.groupMessages = [messageFixture("m1", "First task"), messageFixture("m2", "Twin task")];
    space.groupThreads = space.groupMessages.map(threadFixture);
    space.tasks = [
      taskFixture("t1", "m1", "ready", { assignee: "b1" }),
      taskFixture("t2", "m2", "ready", { assignee: "b5" }),
    ];
    const view = await openBoard();
    await waitFor(() =>
      expect(view.container.querySelectorAll(".board-lanes__card")).toHaveLength(2),
    );

    flush(() => fireEvent.click(element(view, ".board-lanes__filter-toggle")));
    await waitFor(() =>
      expect(view.container.querySelector(".board-lanes__filter-panel")).toBeTruthy(),
    );
    const filter = view.container.querySelector<HTMLSelectElement>(".board-lanes__assignee select");
    if (!filter) throw new Error("no assignee filter");
    const choices = [...filter.options].filter(
      (option) => option.value === "b1" || option.value === "b5",
    );
    expect(choices).toHaveLength(2);
    const labels = choices.map((option) => option.textContent?.trim() ?? "");
    expect(labels.every((label) => label.includes("Scout"))).toBe(true);
    expect(new Set(labels).size).toBe(2);
    const labelOf = new Map(choices.map((option) => [option.value, option.textContent?.trim()]));

    const shown = [
      ...view.container.querySelectorAll(".board-lanes__card .board-lanes__person"),
    ].map((span) => span.textContent?.trim() ?? "");
    expect(shown).toHaveLength(2);
    expect(shown.every((text) => text === labelOf.get("b1") || text === labelOf.get("b5"))).toBe(
      true,
    );
    expect(new Set(shown).size).toBe(2);

    // Choosing the second Scout narrows the list to its own Task.
    flush(() => fireEvent.change(filter, { target: { value: "b5" } }));
    await waitFor(() =>
      expect(view.container.querySelectorAll(".board-lanes__card")).toHaveLength(1),
    );
    expect(element(view, ".board-lanes__card-name").textContent).toBe("Twin task");

    // The card's Bot line reads the same name the filter offered.
    flush(() => fireEvent.click(element(view, ".board-lanes__card")));
    await waitFor(() => expect(element(view, ".task-dialog__title")).toBeTruthy());
    expect(element(view, ".task-dialog .task-dialog__bot").textContent).toContain(
      labelOf.get("b5") ?? "",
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
    // A named User row is a role menu; Everyone below keeps its native Select.
    const setRole = async (name: string, role: "read" | "post" | "manage"): Promise<void> => {
      const row = rowNamed(name);
      const trigger = within(row).getByRole<HTMLButtonElement>("button", {
        name: t("boards.grants.roleFor", { name }),
      });
      await waitFor(() => expect(trigger.disabled).toBe(false));
      flush(() => fireEvent.click(trigger));
      const roleLabel =
        role === "manage"
          ? t("group.role.manage")
          : role === "read"
            ? t("group.role.read")
            : t("group.role.post");
      const item = await waitFor(() => {
        const found = [
          ...document.querySelectorAll<HTMLElement>('[role="menuitem"], [role="menuitemradio"]'),
        ].find((known) => known.textContent?.startsWith(roleLabel));
        if (!found) throw new Error(`no ${roleLabel} role item`);
        return found;
      });
      flush(() => fireEvent.click(item));
    };
    await waitFor(() => expect(rowNamed("Grace")).toBeTruthy());
    await drain();
    await setRole("Grace", "manage");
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
    await waitFor(() => expect(rowNamed("Quill").querySelector(".inline-confirm")).toBeTruthy());
    flush(() =>
      fireEvent.click(
        rowNamed("Quill").querySelector<HTMLButtonElement>(".inline-confirm .btn--danger")!,
      ),
    );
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
    await setRole("Grace", "read");
    await waitFor(() =>
      expect(document.querySelector(".board-settings [role=alert]")?.textContent).toContain(
        "You do not have permission to change this Board.",
      ),
    );
  });

  it("lists its Pages and Files in Library and opens a Page", async () => {
    const page = pageOf({ id: "pg1", chat: "board1", title: "Launch plan", current_version: 2 });
    space.pages = [page];
    space.boards = [boardFixture()];
    space.boardLibraries = {
      board1: {
        pages: [{ ...page, shared: false }],
        files: [fileOf({ id: "lf1", chat: "board1", name: "plan.html" })],
        pins: [],
      },
    };
    const view = await openBoard();
    flush(() => fireEvent.click(tab(view, "Library")));
    await waitFor(() =>
      expect(element(view, ".board-library__row").textContent).toContain("Launch plan"),
    );
    expect(element(view, ".board-library").textContent).toContain("plan.html");
    expect(element(view, ".board-library").textContent).toContain("Version 2");

    flush(() => fireEvent.click(element(view, ".board-library__row")));
    await waitFor(() => expect(element(view, ".page-viewer__frame")).toBeTruthy());
    expect(element<HTMLIFrameElement>(view, ".page-viewer__frame").src).toContain(
      "/api/pages/pg1/content",
    );
  });

  it("searches Board Library rows by name and keeps pins through the Space", async () => {
    const plan = pageOf({ id: "pg1", chat: "board1", title: "Launch plan" });
    const notes = pageOf({ id: "pg2", chat: "board1", title: "Notes" });
    space.pages = [plan, notes];
    space.boards = [boardFixture()];
    space.boardLibraries = {
      board1: {
        pages: [
          { ...plan, shared: false },
          { ...notes, shared: false },
        ],
        files: [fileOf({ id: "lf1", chat: "board1", name: "plan.html" })],
        pins: [],
      },
    };
    const view = await openBoard();
    flush(() => fireEvent.click(tab(view, "Library")));
    await waitFor(() => expect(element(view, ".board-library__search")).toBeTruthy());

    // The search narrows the loaded rows at once, whatever the case, and keeps
    // the kind narrowing it started from.
    const search = element<HTMLInputElement>(view, ".board-library__search .search-input__field");
    flush(() => fireEvent.input(search, { target: { value: "PLAN" } }));
    expect(view.container.querySelectorAll(".board-library__row")).toHaveLength(1);
    expect(element(view, ".board-library__row").textContent).toContain("Launch plan");
    expect(view.container.querySelector('.board-library__file[data-file="lf1"]')).toBeTruthy();
    flush(() => fireEvent.input(search, { target: { value: "notes" } }));
    expect(element(view, ".board-library__row").textContent).toContain("Notes");
    expect(view.container.querySelector(".board-library__file")).toBeNull();
    flush(() => fireEvent.input(search, { target: { value: "nothing" } }));
    expect(element(view, ".board-library").textContent).toContain(
      "Nothing here matches your search.",
    );
    // Clearing also clears the words.
    flush(() => fireEvent.click(button(view, "Clear filters")));
    expect(
      element<HTMLInputElement>(view, ".board-library__search .search-input__field").value,
    ).toBe("");
    expect(view.container.querySelectorAll(".board-library__row")).toHaveLength(2);

    // The pin control sits beside the row's own control, never inside it.
    const pin = view.container.querySelector<HTMLButtonElement>(
      '.board-library__item button[aria-label="Pin Launch plan"]',
    );
    expect(pin?.getAttribute("aria-pressed")).toBe("false");
    expect(pin?.closest(".board-library__row")).toBeNull();
    flush(() => fireEvent.click(pin!));
    await waitFor(() =>
      expect(space.libraryPinSets).toEqual([
        { scope: "board1", item_kind: "page", item_id: "pg1", pinned: true },
      ]),
    );
    // A pinned item moves to the Pinned group and appears once.
    await waitFor(() =>
      expect(
        [...view.container.querySelectorAll<HTMLElement>(".board-library__title")].map(
          (known) => known.textContent,
        ),
      ).toEqual(["Pinned", "Pages", "Files"]),
    );
    expect(
      view.container.querySelectorAll('.board-library__row[aria-label="Open Page Launch plan"]'),
    ).toHaveLength(1);
    expect(
      view.container
        .querySelector(".board-library__title")
        ?.closest(".board-library__group")
        ?.querySelector(".board-library__row")?.textContent,
    ).toContain("Launch plan");
  });

  it("shows the pins the Space keeps for this reader in Board Library", async () => {
    const page = pageOf({ id: "pg1", chat: "board1", title: "Launch plan" });
    space.pages = [page];
    space.boards = [boardFixture()];
    space.libraryPins["u1:board1"] = [
      { item_kind: "file", item_id: "lf1" },
      { item_kind: "page", item_id: "gone" },
    ];
    space.boardLibraries = {
      board1: {
        pages: [{ ...page, shared: false }],
        files: [fileOf({ id: "lf1", chat: "board1", name: "plan.html" })],
        pins: [],
      },
    };
    const view = await openBoard();
    flush(() => fireEvent.click(tab(view, "Library")));
    await waitFor(() =>
      expect(
        [...view.container.querySelectorAll<HTMLElement>(".board-library__title")].map(
          (known) => known.textContent,
        ),
      ).toEqual(["Pinned", "Pages"]),
    );
    // Only the File is pinned, and it appears once: under Pinned, not Files.
    expect(view.container.querySelectorAll('.board-library__file[data-file="lf1"]')).toHaveLength(
      1,
    );
    expect(view.container.querySelector(".board-library__pin.is-pinned")).toBeTruthy();
    expect(space.libraryPinSets).toEqual([]);
  });

  it("lists Library Pages and Files as one row each, with one download action", async () => {
    const page = pageOf({ id: "pg1", chat: "board1", title: "Launch plan", current_version: 2 });
    space.pages = [page];
    space.boards = [boardFixture()];
    space.boardLibraries = {
      board1: {
        pages: [{ ...page, shared: false }],
        pins: [],
        files: [
          fileOf({
            id: "lf1",
            chat: "board1",
            name: "notes.md",
            media_type: "text/markdown",
            author: { kind: "user", id: "u1" },
          }),
          fileOf({
            id: "lf2",
            chat: "board1",
            name: "photo.png",
            media_type: "image/png",
            author: { kind: "user", id: "u1" },
          }),
        ],
      },
    };
    const view = await openBoard();
    flush(() => fireEvent.click(tab(view, "Library")));
    await waitFor(() => expect(element(view, ".board-library__row")).toBeTruthy());

    // The whole Page row is its one button and the verb lives inside it.
    const pageRow = element<HTMLButtonElement>(view, ".board-library__row");
    expect(pageRow.getAttribute("aria-label")).toBe("Open Page Launch plan");
    expect(pageRow.textContent).toContain("Open");
    expect(pageRow.querySelectorAll("button")).toHaveLength(0);

    // A regular File downloads from exactly one labelled anchor.
    const notes = element(view, '[data-file="lf1"]');
    const notesDownload = notes.querySelectorAll<HTMLAnchorElement>("a[download]");
    expect(notesDownload).toHaveLength(1);
    expect(notesDownload[0]!.getAttribute("href")).toBe("/api/files/lf1");
    expect(notesDownload[0]!.download).toBe("notes.md");
    expect(notesDownload[0]!.getAttribute("aria-label")).toContain("Download");
    expect(notes.querySelector("a.file-card-row")).toBeNull();

    // A safe raster preview keeps its lightbox and still has one download.
    const photo = element(view, '[data-file="lf2"]');
    const preview = element<HTMLButtonElement>(view, '[data-file="lf2"] .file-card-row__preview');
    flush(() => fireEvent.click(preview));
    await waitFor(() => expect(document.querySelector(".file-lightbox__image")).toBeTruthy());
    flush(() => fireEvent.keyDown(document, { key: "Escape" }));
    await waitFor(() => expect(document.querySelector(".file-lightbox__image")).toBeNull());
    await waitFor(() => expect(document.activeElement).toBe(preview));
    expect(photo.querySelectorAll("a[download]")).toHaveLength(1);

    // A preview that fails to load falls back to the plain row, never to a
    // missing download.
    flush(() => fireEvent.error(element(view, '[data-file="lf2"] .file-card-row__image')));
    await waitFor(() =>
      expect(view.container.querySelector('[data-file="lf2"] .file-card-row__preview')).toBeNull(),
    );
    expect(photo.querySelectorAll("a[download]")).toHaveLength(1);

    // Opening the Page returns focus to the row it came from.
    flush(() => fireEvent.click(pageRow));
    await waitFor(() => expect(element(view, ".page-viewer__frame")).toBeTruthy());
    history.back();
    await waitFor(() => expect(document.querySelector(".page-viewer")).toBeNull());
    await waitFor(() => expect(document.activeElement).toBe(pageRow));
  });

  it("uploads and removes Files in Board Library with role boundaries and confirmation", async () => {
    const ownFile = fileOf({
      id: "lf1",
      chat: "board1",
      name: "spec.pdf",
      author: { kind: "user", id: "u1" },
    });
    const otherFile = fileOf({
      id: "lf2",
      chat: "board1",
      name: "brief.txt",
      author: { kind: "user", id: "u2" },
    });
    const uploadedFile = fileOf({
      id: "lf3",
      chat: "board1",
      name: "notes.md",
      author: { kind: "user", id: "u1" },
    });
    space.boards = [
      boardFixture({
        owner: "u2",
        members: [{ member: { kind: "user", id: "u1" }, role: "post" }],
      }),
    ];
    space.boardLibraries = {
      board1: {
        pages: [],
        files: [ownFile, otherFile],
        pins: [],
      },
    };
    const uploadSpy = vi.spyOn(api, "uploadFile").mockImplementation(async (chat) => {
      space.boardLibraries[chat] = {
        pages: [],
        files: [...(space.boardLibraries[chat]?.files ?? []), uploadedFile],
        pins: [],
      };
      return uploadedFile;
    });
    try {
      const view = await openBoard();
      flush(() => fireEvent.click(tab(view, "Library")));
      await waitFor(() =>
        expect(view.container.querySelectorAll(".board-library__file")).toHaveLength(2),
      );

      // Post member sees Remove only on their own upload, never on another member's File.
      const ownRow = element(view, '.board-library__file[data-file="lf1"]');
      const otherRow = element(view, '.board-library__file[data-file="lf2"]');
      expect(ownRow.querySelector(".board-library__file-actions .btn")?.textContent?.trim()).toBe(
        "Remove",
      );
      // Every reader may pin a File; only its uploader or a manager may remove it.
      expect(otherRow.querySelector(".board-library__pin")).toBeTruthy();
      expect(otherRow.querySelector(".board-library__file-actions .btn")).toBeNull();

      // Upload via file input calls uploadFile against the Board and refreshes the list.
      const input = element<HTMLInputElement>(view, ".board-library__input");
      const file = new File(["# Notes"], "notes.md", { type: "text/markdown" });
      flush(() => fireEvent.change(input, { target: { files: [file] } }));
      await waitFor(() =>
        expect(uploadSpy).toHaveBeenCalledWith(
          "board1",
          file,
          "notes.md",
          "text/markdown",
          expect.objectContaining({ signal: expect.any(AbortSignal) }),
        ),
      );
      await waitFor(() =>
        expect(view.container.querySelectorAll(".board-library__file")).toHaveLength(3),
      );

      // Removing a File arms InlineConfirm first (Cancel on left, Remove on right).
      const liveOwnRow = () => element(view, '.board-library__file[data-file="lf1"]');
      const removeButton = liveOwnRow().querySelector<HTMLButtonElement>(
        ".board-library__file-actions .btn",
      )!;
      flush(() => fireEvent.click(removeButton));
      await waitFor(() => expect(liveOwnRow().querySelector(".inline-confirm")).toBeTruthy());
      const confirmButtons = [
        ...liveOwnRow().querySelectorAll<HTMLButtonElement>(".inline-confirm__actions button"),
      ];
      expect(confirmButtons.map((known) => known.textContent?.trim())).toEqual([
        "Cancel",
        "Remove",
      ]);
      expect(space.boardFileDeletes).toEqual([]);
      flush(() => fireEvent.click(confirmButtons[1]!));
      await waitFor(() =>
        expect(space.boardFileDeletes).toEqual([{ board: "board1", file: "lf1" }]),
      );
      await waitFor(() =>
        expect(view.container.querySelector('.board-library__file[data-file="lf1"]')).toBeNull(),
      );

      // An upload refused as too large keeps the Library usable and surfaces the error.
      uploadSpy.mockRejectedValueOnce(new ApiError(413, "invalid_argument", "too large"));
      const big = new File(["x"], "huge.bin", { type: "application/octet-stream" });
      flush(() => fireEvent.change(input, { target: { files: [big] } }));
      await waitFor(() =>
        expect(element(view, ".board-library__banner").textContent).toContain("100 MB"),
      );
    } finally {
      uploadSpy.mockRestore();
    }
  });

  it("keeps a Canvas draft when a newer revision wins", async () => {
    space.boards = [boardFixture()];
    space.boardCanvases = {
      board1: {
        revision: 3,
        content: "# Old plan",
        updated_at: "2026-01-01T08:00:00.000Z",
        updated_by: { kind: "user", id: "u1" },
      },
    };
    const view = await openBoard();
    flush(() => fireEvent.click(tab(view, "Canvas")));
    await waitFor(() => expect(element(view, ".board-canvas__title").textContent).toBe("Canvas"));
    expect(element(view, ".board-canvas__read").textContent).toContain("Old plan");

    flush(() => fireEvent.click(button(view, "Edit")));
    const editor = element<HTMLTextAreaElement>(view, ".board-canvas__textarea");
    flush(() => fireEvent.input(editor, { target: { value: "# My plan" } }));
    // Another manager saves first; this reader's Save names revision 3.
    space.boardCanvases.board1 = {
      ...space.boardCanvases.board1!,
      revision: 4,
      content: "# Their plan",
    };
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

  it("starts a blank Board Canvas on revision zero", async () => {
    space.boards = [boardFixture()];
    const view = await openBoard();
    flush(() => fireEvent.click(tab(view, "Canvas")));
    await waitFor(() => expect(element(view, ".board-canvas__blank")).toBeTruthy());
    flush(() => fireEvent.click(button(view, "Edit")));
    const editor = element<HTMLTextAreaElement>(view, ".board-canvas__textarea");
    flush(() => fireEvent.input(editor, { target: { value: "# Spec\nFirst revision" } }));
    flush(() => fireEvent.click(button(view, "Save")));
    await waitFor(() => expect(space.boardCanvases.board1?.revision).toBe(1));
    await waitFor(() =>
      expect(element(view, ".board-canvas__read").textContent).toContain("First revision"),
    );
  });

  it("archives into a read-only Board and restores it", async () => {
    space.boards = [boardFixture()];
    space.groupMessages = [messageFixture("m1", "Prep launch")];
    space.groupThreads = space.groupMessages.map(threadFixture);
    space.tasks = [taskFixture("t1", "m1", "ready")];
    const view = await openBoard();

    // Archive lives in the More menu; canceling its confirmation returns focus
    // to that menu's trigger.
    await boardAction(view, "Archive");
    await waitFor(() => expect(element(view, ".inline-confirm")).toBeTruthy());
    flush(() => fireEvent.click(element(view, ".inline-confirm button")));
    await waitFor(() => expect(view.container.querySelector(".inline-confirm")).toBeNull());
    await waitFor(() =>
      expect(document.activeElement).toBe(
        element(view, ".board-view .page__actions [aria-haspopup='menu']"),
      ),
    );
    await boardAction(view, "Archive");
    flush(() => fireEvent.click(element(view, ".inline-confirm .btn--primary")));
    await waitFor(() => expect(space.boardArchives).toEqual([{ board: "board1", archived: true }]));
    await waitFor(() =>
      expect(element(view, ".board-view__note").textContent).toContain("archived"),
    );
    expect(view.container.querySelector(".board-view__tasks-head .btn--primary")).toBeNull();

    flush(() => fireEvent.click(tab(view, "Canvas")));
    await waitFor(() => expect(element(view, ".board-canvas")).toBeTruthy());
    await waitFor(() => expect(element(view, ".board-canvas").textContent).toContain("read-only"));
    expect(
      [...view.container.querySelectorAll(".board-canvas button")].some(
        (known) => known.textContent?.trim() === "Edit",
      ),
    ).toBe(false);

    flush(() => fireEvent.click(tab(view, "Library")));
    await waitFor(() => expect(element(view, ".board-library")).toBeTruthy());
    expect(view.container.querySelector(".board-library__upload")).toBeNull();
    expect(view.container.querySelector(".board-library__input")).toBeNull();

    // Restore returns the controls the archive withheld.
    await boardAction(view, "Restore");
    await waitFor(() =>
      expect(space.boardArchives.at(-1)).toEqual({ board: "board1", archived: false }),
    );
    await waitFor(() => expect(view.container.querySelector(".board-view__note")).toBeNull());
    flush(() => fireEvent.click(tab(view, "Tasks")));
    await waitFor(() => expect(button(view, "New Task")).toBeTruthy());
  });

  it("keeps an archived Board's Task card read-only", async () => {
    space.boards = [boardFixture({ archived: true })];
    space.groupMessages = [messageFixture("m1", "Prep launch")];
    space.groupThreads = space.groupMessages.map(threadFixture);
    space.tasks = [taskFixture("t1", "m1", "ready")];
    const view = renderApp();
    await waitFor(() => expect(workspaceTrigger(view)).toBeTruthy());
    // Only archived Boards exist: the Roster keeps the section and its filter
    // visible instead of hiding the archived Boards.
    await waitFor(() => expect(view.container.querySelector(".roster__boards-head")).toBeTruthy());
    expect(view.container.querySelector(".roster__boards-filter")).toBeTruthy();
    await chooseWorkspace(view, "Boards");
    const boardsPage = element<HTMLElement>(view, ".boards-page");
    await waitFor(() =>
      expect(within(boardsPage).getByRole("button", { name: /Archived/ })).toBeTruthy(),
    );
    flush(() => fireEvent.click(within(boardsPage).getByRole("button", { name: /Archived/ })));
    await waitFor(() => expect(element(view, ".boards-page__row")).toBeTruthy());
    flush(() => fireEvent.click(element(view, ".boards-page__row")));
    await waitFor(() => expect(element(view, ".board-lanes__card")).toBeTruthy());
    flush(() => fireEvent.click(element(view, ".board-lanes__card")));
    await waitFor(() => expect(taskDialog()).toBeTruthy());
    await waitFor(() => expect(document.querySelector(".task-dialog__readonly")).toBeTruthy());
    expect(document.querySelector(".task-dialog__composer")).toBeNull();
    expect(document.querySelector(".task-dialog__input")).toBeNull();
    const more = document.querySelector<HTMLButtonElement>(".task-dialog__more");
    if (!more) throw new Error("no More control on the Task card");
    flush(() => fireEvent.click(more));
    await waitFor(() => expect(document.querySelector(".task-dialog__menu")).toBeTruthy());
    expect(document.querySelector('[data-task-action="edit"]')).toBeNull();
    expect(document.querySelector('[data-task-action="cancel"]')).toBeNull();
    expect(document.querySelector('[data-task-action="reopen"]')).toBeNull();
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
    await waitFor(() => expect(document.querySelector(".search-input__field")).toBeTruthy());
    flush(() =>
      fireEvent.input(document.querySelector<HTMLInputElement>(".search-input__field")!, {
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
    await waitFor(() => expect(element(view, ".board-view .board-scope__label")).toBeTruthy());
    expect(element(view, ".board-view .board-scope__label").textContent).toBe("Launch Board");
    expect(document.querySelector(".search")).toBeNull();
    expect(view.container.querySelector(".chat__name--group")).toBeNull();
  });

  it("answers a Question in the Task Thread and reflects the resumed Task", async () => {
    waitingBoard();
    space.questions = [questionFixture()];
    const view = await openBoardTask();
    await waitFor(() => expect(element(view, ".task-dialog__requests .question")).toBeTruthy());

    flush(() => fireEvent.click(within(document.body).getByRole("button", { name: "Staging" })));
    flush(() => fireEvent.click(within(document.body).getByRole("button", { name: "Send" })));
    await waitFor(() =>
      expect(space.questionDecisions).toContainEqual({
        question: "q1",
        decision: { kind: "answered", text: "Staging", option: 0 },
      }),
    );
    await waitFor(() =>
      expect(document.querySelector(".task-dialog__requests .question")).toBeNull(),
    );

    // The Space resumes the Run; the Board shows the Task it returns to.
    space.tasks = space.tasks.map((task) =>
      task.task === "t1" ? { ...task, state: "claimed" as const } : task,
    );
    record("neha.task.state_changed", { task: "t1", state: "claimed", by: "u1" });
    await waitFor(() =>
      expect(element(view, ".task-dialog .state-pill").textContent).toContain("Claimed"),
    );
  });

  it("opens the waiting requests before the dependency context and the work log", async () => {
    space.boards = [boardFixture()];
    space.groupMessages = [
      messageFixture("m0", "Prerequisite work"),
      messageFixture("m1", "Main work"),
      messageFixture("m2", "Following work"),
    ];
    space.groupThreads = space.groupMessages.map(threadFixture);
    space.tasks = [
      taskFixture("t0", "m0", "completed"),
      taskFixture("t1", "m1", "blocked", { needs: ["t0"], active_run: "r1" }),
      taskFixture("t2", "m2", "waiting", { needs: ["t1"] }),
    ];
    space.approvals = [approvalFixture({ thread: "m1" })];
    const view = await openBoard();
    await waitFor(() =>
      expect(view.container.querySelectorAll(".board-lanes__card")).toHaveLength(3),
    );
    flush(() =>
      fireEvent.click(
        [...view.container.querySelectorAll<HTMLButtonElement>(".board-lanes__card")].find(
          (card) => card.querySelector(".board-lanes__card-name")?.textContent === "Main work",
        )!,
      ),
    );
    await waitFor(() => expect(taskDialog()).toBeTruthy());
    await waitFor(() => expect(element(view, ".task-dialog__requests .approval")).toBeTruthy());

    // Requests lead the card, then its direct dependencies, then the log.
    const requests = element(view, ".task-dialog__requests");
    const dependencies = element(view, ".task-dialog__dependencies");
    const log = element(view, ".task-dialog__log");
    expect(requests.compareDocumentPosition(dependencies) & Node.DOCUMENT_POSITION_FOLLOWING).toBe(
      Node.DOCUMENT_POSITION_FOLLOWING,
    );
    expect(dependencies.compareDocumentPosition(log) & Node.DOCUMENT_POSITION_FOLLOWING).toBe(
      Node.DOCUMENT_POSITION_FOLLOWING,
    );

    // Only the direct prerequisite and the direct dependent are named.
    expect(dependencies.textContent).toContain("Prerequisite work");
    expect(dependencies.textContent).toContain("Completed");
    expect(dependencies.textContent).toContain("Following work");
    expect(log.textContent).toContain("Work log");
  });

  it("allows and denies an Approval in the Task Thread", async () => {
    waitingBoard();
    space.approvals = [
      approvalFixture({ approval: "a1" }),
      approvalFixture({ approval: "a2", action: "act2", reason: "rule", rule: "rule1" }),
    ];
    const view = await openBoardTask();
    await waitFor(() =>
      expect(document.querySelectorAll(".task-dialog__requests .approval")).toHaveLength(1),
    );
    expect(within(document.body).getByText("1 of 2")).toBeTruthy();

    flush(() => fireEvent.click(button(view, "Allow once")));
    await waitFor(() =>
      expect(space.decisions).toContainEqual({ approval: "a1", allow: true, lasting: false }),
    );
    await waitFor(() =>
      expect(document.querySelector('[data-approval="a1"] .approval__outcome')?.textContent).toBe(
        "Allowed once",
      ),
    );
    await waitFor(() => expect(document.querySelector('[data-approval="a2"]')).toBeTruthy());
    expect(document.querySelectorAll(".task-dialog__requests .approval")).toHaveLength(2);
    await drain();
    flush(() => fireEvent.click(button(view, "Deny")));
    await waitFor(() =>
      expect(space.decisions).toContainEqual({ approval: "a2", allow: false, lasting: false }),
    );
    await waitFor(() =>
      expect(document.querySelector('[data-approval="a2"] .approval__outcome')?.textContent).toBe(
        "Action denied",
      ),
    );
    expect(document.querySelector(".task-dialog__requests .approval__actions")).toBeNull();
  });

  it("opens Settings → Permissions from a Board Task's Approval Card", async () => {
    waitingBoard();
    space.approvals = [approvalFixture({ reason: "rule", rule: "rule1" })];
    const view = await openBoardTask();
    await waitFor(() => expect(element(view, ".task-dialog__requests .approval")).toBeTruthy());

    flush(() =>
      fireEvent.click(within(document.body).getByRole("button", { name: "Approval settings" })),
    );
    await waitFor(() => expect(element(view, ".settings")).toBeTruthy());
    expect(element(view, ".settings__pane").getAttribute("aria-label")).toBe("Approvals");
    expect(space.decisions).toEqual([]);
    // The Task card closes before Settings opens over the Board.
    expect(document.querySelector(".task-dialog")).toBeNull();

    await waitFor(() =>
      expect(element(view, ".settings .dialog__close")).toHaveProperty("disabled", false),
    );
    flush(() => fireEvent.click(element(view, ".settings .dialog__close")));
    await waitFor(() => expect(view.baseElement.querySelector(".settings")).toBeNull());
    expect(document.querySelector(".task-dialog")).toBeNull();
    expect(element(view, ".board-view")).toBeTruthy();
  });

  it("offers a solo Board the lasting answer and sends it", async () => {
    waitingBoard();
    // Only the owner is human on this Board; its Bot does not make it shared.
    space.boards = [
      boardFixture({
        members: [
          { member: { kind: "user", id: "u1" }, role: "manage" },
          { member: { kind: "bot", id: "b2" }, added_by: "u1", role: "post" },
        ],
      }),
    ];
    space.approvals = [
      approvalFixture({
        lasting_scope: { local_computer: { computer: "c1" } },
      }),
    ];
    const view = await openBoardTask();
    await waitFor(() =>
      expect(document.querySelector(".task-dialog__requests .approval")).toBeTruthy(),
    );
    flush(() => fireEvent.click(button(view, "Allow all my Bots")));
    await waitFor(() =>
      expect(space.decisions).toContainEqual({ approval: "a1", allow: true, lasting: true }),
    );
    await waitFor(() =>
      expect(document.querySelector('[data-approval="a1"] .approval__outcome')?.textContent).toBe(
        "Allowed · all your Bots can use this computer",
      ),
    );
  });

  it("keeps a shared Board's answer one-time", async () => {
    waitingBoard();
    space.approvals = [
      approvalFixture({
        lasting_scope: { local_computer: { computer: "c1" } },
      }),
    ];
    const view = await openBoardTask();
    await waitFor(() =>
      expect(document.querySelector(".task-dialog__requests .approval")).toBeTruthy(),
    );
    // The default Board has a second human member, so no lasting answer shows.
    expect(view.container.textContent).not.toContain("Allow all my Bots");
    flush(() => fireEvent.click(button(view, "Allow once")));
    await waitFor(() =>
      expect(space.decisions).toContainEqual({ approval: "a1", allow: true, lasting: false }),
    );
    await waitFor(() =>
      expect(document.querySelector('[data-approval="a1"] .approval__outcome')?.textContent).toBe(
        "Allowed once",
      ),
    );
  });

  it("lets the machine owner allow every Bot from a shared Board", async () => {
    // The default Board has a second human member, so it is shared; the
    // machine owner's own first-use answer still sets that machine's policy.
    waitingBoard();
    space.approvals = [
      approvalFixture({
        computer: "p9",
        lasting_scope: { local_computer: { computer: "p9" } },
      }),
    ];
    const view = await openBoardTask();
    await waitFor(() =>
      expect(document.querySelector(".task-dialog__requests .approval")).toBeTruthy(),
    );
    flush(() => fireEvent.click(button(view, "Allow all Bots on Laptop")));
    await waitFor(() =>
      expect(space.decisions).toContainEqual({ approval: "a1", allow: true, lasting: true }),
    );
    await waitFor(() =>
      expect(document.querySelector('[data-approval="a1"] .approval__outcome')?.textContent).toBe(
        "Allowed · all your Bots can use Laptop",
      ),
    );
  });

  it("keeps a Board Task's Approval Card and shows another client's answer", async () => {
    waitingBoard();
    space.approvals = [
      approvalFixture({
        approval: "a1",
        lasting_scope: { local_computer: { computer: "c1" } },
      }),
      approvalFixture({ approval: "a2", action: "act2", reason: "rule", rule: "rule1" }),
    ];
    const view = await openBoardTask();
    await waitFor(() =>
      expect(document.querySelectorAll(".task-dialog__requests .approval")).toHaveLength(1),
    );

    // Another client answers both; the Space's waiting list no longer carries
    // either Card, and a live decision event is the only word about them.
    space.approvals = [];
    record("neha.approval.decided", {
      approval: "a1",
      run: "r1",
      allow: true,
      lasting: true,
      user: "u1",
      rule: null,
    });
    record("neha.approval.decided", {
      approval: "a2",
      run: "r1",
      allow: false,
      lasting: false,
      user: "u1",
      rule: null,
    });
    await waitFor(() =>
      expect(document.querySelector('[data-approval="a1"] .approval__outcome')?.textContent).toBe(
        "Allowed · all your Bots can use this computer",
      ),
    );
    expect(document.querySelector('[data-approval="a2"] .approval__outcome')?.textContent).toBe(
      "Action denied",
    );
    expect(document.querySelectorAll(".task-dialog__requests .approval")).toHaveLength(2);
    expect(document.querySelector(".task-dialog__requests .approval__actions")).toBeNull();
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
      expect(document.querySelector(".task-dialog__requests .credential")).toBeTruthy(),
    );
    flush(() => fireEvent.click(button(view, "Open")));
    flush(() => fireEvent.click(button(view, "Decline")));
    await waitFor(() => expect(space.vaultDeclines).toContain("vr1"));
  });

  it("answers a Control request with Not now in the Task Thread", async () => {
    waitingBoard(taskFixture("t1", "m1", "blocked", { active_run: "r1" }));
    space.runs.r1 = { status: "waiting" };
    space.waiting.r1 = {
      reason: "control_request",
      text: "Open the payment window",
      answer: null,
      request: "req1",
    };
    const view = await openBoardTask();
    await waitFor(() =>
      expect(element(view, ".task-dialog__requests .control-request")).toBeTruthy(),
    );
    // A browser without the Bot's Screen can withdraw the request, not accept it.
    expect(button(view, "Take control").disabled).toBe(true);
    flush(() => fireEvent.click(button(view, "Not now")));
    await waitFor(() =>
      expect(space.takeovers).toEqual([{ run: "r1", request: "req1", take_control: false }]),
    );
    await waitFor(() =>
      expect(document.querySelector(".task-dialog__requests .control-request")).toBeNull(),
    );
  });

  it("edits a Board Task through the shared Task form", async () => {
    waitingBoard(taskFixture("t1", "m1", "ready"));
    const view = await openBoardTask();
    await taskMenuAction("edit");
    const form = await waitFor(() => {
      const found = document.querySelector<HTMLElement>(".task-form");
      if (!found) throw new Error("no Task form");
      return found;
    });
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
    await taskMenuAction("cancel");
    expect(space.taskCancels).toEqual([]);
    const confirm = await waitFor(() => {
      const found = document.querySelector<HTMLButtonElement>(
        ".task-dialog__confirm .inline-confirm .btn--danger",
      );
      if (!found) throw new Error("no cancel confirmation");
      return found;
    });
    flush(() => fireEvent.click(confirm));
    await waitFor(() => expect(space.taskCancels).toEqual(["t1"]));
    view.unmount();
  });

  it("offers a completed Board Task's owner the reopen", async () => {
    space.boards = [boardFixture()];
    space.groupMessages = [messageFixture("m1", "Prep launch")];
    space.groupThreads = space.groupMessages.map(threadFixture);
    space.tasks = [taskFixture("t2", "m1", "completed")];
    const view = await openBoard();
    await waitFor(() => expect(element(view, ".board-lanes__card")).toBeTruthy());
    flush(() => fireEvent.click(element(view, ".board-lanes__card")));
    await waitFor(() => expect(taskDialog()).toBeTruthy());
    await taskMenuAction("reopen");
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
      board1: {
        revision: 1,
        content: "# Draft",
        updated_at: "2026-01-01T08:00:00.000Z",
        updated_by: { kind: "user", id: "u2" },
      },
    };
    const view = await openBoard();
    expect(
      element(view, ".board-view__actions").querySelector('button[aria-label="Share"]'),
    ).toBeNull();
    flush(() => fireEvent.click(tab(view, "Canvas")));
    await waitFor(() => expect(element(view, ".board-canvas__title").textContent).toBe("Canvas"));
    flush(() => fireEvent.click(button(view, "Edit")));
    const editor = element<HTMLTextAreaElement>(view, ".board-canvas__textarea");
    flush(() => fireEvent.input(editor, { target: { value: "# Published" } }));
    flush(() => fireEvent.click(button(view, "Save")));
    await waitFor(() => expect(space.boardCanvases.board1?.content).toBe("# Published"));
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
    await waitFor(() => expect(document.querySelector(".search-input__field")).toBeTruthy());
    flush(() =>
      fireEvent.input(document.querySelector<HTMLInputElement>(".search-input__field")!, {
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
    await waitFor(() => expect(element(view, ".task-dialog__title")).toBeTruthy());
    expect(element(view, ".board-view .board-scope__label").textContent).toBe("Launch Board");
    expect(element(view, ".task-dialog__title").textContent).toBe("Prep launch");
    expect(document.querySelector(".search")).toBeNull();
  });

  it("opens a Board File from Search in Library", async () => {
    space.boards = [boardFixture()];
    space.groupMessages = [messageFixture("m1", "Prep launch")];
    space.groupThreads = space.groupMessages.map(threadFixture);
    space.tasks = [taskFixture("t1", "m1", "ready")];
    space.boardLibraries = {
      board1: {
        pages: [],
        files: [fileOf({ id: "lf1", chat: "board1", name: "plan.html" })],
        pins: [],
      },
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
    const scrolledFiles: string[] = [];
    const originalScrollIntoView = HTMLElement.prototype.scrollIntoView;
    HTMLElement.prototype.scrollIntoView = function (this: HTMLElement) {
      if (this.dataset.file) scrolledFiles.push(this.dataset.file);
    };
    try {
      const view = await openChat();
      const entry = [...view.container.querySelectorAll<HTMLButtonElement>(".roster__search")][0];
      flush(() => fireEvent.click(entry!));
      await waitFor(() => expect(document.querySelector(".search-input__field")).toBeTruthy());
      flush(() =>
        fireEvent.input(document.querySelector<HTMLInputElement>(".search-input__field")!, {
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
        expect(view.container.querySelector(".board-library__file.is-focused")).toBeTruthy(),
      );
      await waitFor(() => expect(scrolledFiles).toEqual(["lf1"]));
      expect(element(view, ".board-view__tabs [aria-selected=true]").textContent).toBe("Library");
      expect(document.querySelector(".search")).toBeNull();
    } finally {
      HTMLElement.prototype.scrollIntoView = originalScrollIntoView;
    }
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
      expect(element(view, ".board-view .board-scope__label").textContent).toBe("Launch Board"),
    );
  });

  it("keeps an archived Board read-only while allowing existing Grants to be revoked", async () => {
    space.boards = [boardFixture({ archived: true })];
    space.extraBots = [space.otherBot];
    const view = renderApp();
    await chooseWorkspace(view, "Boards");
    const boardsPage = element<HTMLElement>(view, ".boards-page");
    await waitFor(() =>
      expect(within(boardsPage).getByRole("button", { name: /Archived/ })).toBeTruthy(),
    );
    flush(() => fireEvent.click(within(boardsPage).getByRole("button", { name: /Archived/ })));
    await waitFor(() => expect(element(view, ".boards-page__row")).toBeTruthy());
    flush(() => fireEvent.click(element(view, ".boards-page__row")));
    await waitFor(() => expect(element(view, ".board-view .board-scope__label")).toBeTruthy());
    expect(element(view, ".board-view__note").textContent).toContain("archived");
    await boardAction(view, "Board settings");
    const name = view.baseElement.querySelector<HTMLInputElement>('input[name="settings_name"]')!;
    expect(name.disabled).toBe(true);
    expect(space.boardArchives).toEqual([]);
    const dialog = document.querySelector<HTMLElement>(".board-settings")!;
    flush(() => fireEvent.click(within(dialog).getByRole("tab", { name: "Share" })));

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
      expect(document.querySelector(".inline-confirm .btn--danger")).toBeTruthy(),
    );
    flush(() =>
      fireEvent.click(document.querySelector<HTMLButtonElement>(".inline-confirm .btn--danger")!),
    );
    await waitFor(() =>
      expect(space.boardGrantRevokes.at(-1)).toEqual({
        board: "board1",
        principal: { kind: "bot", id: "b2" },
      }),
    );
  });

  it("opens an All Tasks Board Task card without leaving All Tasks, then jumps to its Board", async () => {
    space.boards = [boardFixture()];
    space.groupMessages = [messageFixture("m1", "Prep launch"), messageFixture("m2", "Ship it")];
    space.groupThreads = space.groupMessages.map(threadFixture);
    space.tasks = [
      taskFixture("t1", "m1", "ready", { tags: ["design"] }),
      taskFixture("t2", "m2", "ready", { tags: ["ops"] }),
    ];
    const view = await openChat();
    await chooseWorkspace(view, "All Tasks");
    await waitFor(() =>
      expect(view.container.querySelectorAll(".board-lanes__card")).toHaveLength(2),
    );

    // Clearing the collapsed All Tasks summary returns focus to this view's
    // own Filter trigger, not the document body.
    flush(() => fireEvent.click(element(view, "[data-all-filter]")));
    await waitFor(() =>
      expect(view.container.querySelector(".board-lanes__filter-panel")).toBeTruthy(),
    );
    const design = [...view.container.querySelectorAll<HTMLButtonElement>(".chip")].find(
      (chip) => chip.textContent?.trim() === "design",
    );
    flush(() => fireEvent.click(design!));
    await waitFor(() =>
      expect(view.container.querySelectorAll(".board-lanes__card")).toHaveLength(1),
    );
    const filterTrigger = element<HTMLButtonElement>(view, "[data-all-filter]");
    filterTrigger.focus();
    flush(() => fireEvent.click(filterTrigger));
    await waitFor(() => expect(view.container.querySelector(".task-filter__open")).toBeTruthy());
    flush(() =>
      fireEvent.click(view.container.querySelector<HTMLButtonElement>(".task-filter__clear")!),
    );
    await waitFor(() =>
      expect(view.container.querySelectorAll(".board-lanes__card")).toHaveLength(2),
    );
    expect(document.activeElement).toBe(filterTrigger);

    flush(() => fireEvent.click(element(view, '[data-task="t1"]')));
    await waitFor(() =>
      expect(element(view, ".task-dialog__title").textContent).toBe("Prep launch"),
    );
    expect(taskDialog().dataset.task).toBe("t1");
    expect(taskDialog().dataset.sourceKind).toBe("board");
    // The All Tasks list stays on screen behind the card; no Board step was
    // inserted just to open the Task.
    expect(element(view, ".all-tasks")).toBeTruthy();
    expect(view.container.querySelector(".board-view")).toBeNull();

    // Only the card's explicit source jump leaves the list for the Board.
    await taskMenuAction("open-source");
    await waitFor(() => expect(document.querySelector(".task-dialog")).toBeNull());
    await waitFor(() =>
      expect(element(view, ".board-view .board-scope__label").textContent).toBe("Launch Board"),
    );
    await waitFor(() => expect(document.activeElement).toBe(element(view, '[data-task="t1"]')));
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
    await waitFor(() => expect(element(view, ".task-dialog .approval--group")).toBeTruthy());
    const card = element(view, ".task-dialog .approval--group");
    expect(card.textContent).toContain("Quill");
    expect(card.textContent).not.toContain("Allow once");
    expect(document.querySelector(".task-dialog .approval--group .approval__actions")).toBeNull();
  });

  it("adds a Bot on Share with Post and claiming on, then saves it off in Board settings", async () => {
    space.extraBots = [space.thirdBot];
    space.boards = [boardFixture()];
    const view = await openBoard();
    await boardAction(view, "Board settings");
    await waitFor(() => expect(document.querySelector(".board-settings")).toBeTruthy());
    const dialog = () => document.querySelector<HTMLElement>(".board-settings")!;
    flush(() =>
      fireEvent.click(within(dialog()).getByRole("tab", { name: t("boards.settings.tabShare") })),
    );
    const addBot = within(dialog()).getByRole<HTMLSelectElement>("combobox", {
      name: t("boards.grants.addBot"),
    });
    flush(() => fireEvent.change(addBot, { target: { value: "b3" } }));
    flush(() =>
      fireEvent.click(within(dialog()).getByRole("button", { name: t("boards.grants.addBot") })),
    );
    await waitFor(() =>
      expect(space.boardGrants.at(-1)).toEqual({
        board: "board1",
        principal: { kind: "bot", id: "b3" },
        role: "post",
      }),
    );
    // Adding on Share already turns claiming on for the joining Bot, writing
    // only its Grant and the claimants.
    await waitFor(() =>
      expect(space.boardUpdates.at(-1)).toEqual({
        board: "board1",
        claimants: ["b2", "b3"],
      }),
    );
    flush(() =>
      fireEvent.click(
        within(dialog()).getByRole("tab", { name: t("boards.settings.tabSettings") }),
      ),
    );
    const sageSwitch = () =>
      [...dialog().querySelectorAll<HTMLElement>(".board-settings__choice")]
        .find((row) => row.textContent?.includes("Sage"))
        ?.querySelector<HTMLInputElement>('input[type="checkbox"]');
    await waitFor(() => expect(sageSwitch()?.checked).toBe(true));
    // Turning its claiming off in Advanced saves it without a claim.
    await waitFor(() => expect(sageSwitch()?.disabled).toBe(false));
    flush(() => fireEvent.click(sageSwitch()!));
    flush(() => fireEvent.click(within(dialog()).getByRole("button", { name: t("boards.save") })));
    await waitFor(() => expect(space.boardUpdates.at(-1)?.claimants).toEqual(["b2"]));
  });

  it("keeps a Bot joined on Share when claiming fails and points to Settings → Advanced", async () => {
    space.extraBots = [space.thirdBot];
    space.boards = [boardFixture()];
    const view = await openBoard();
    await boardAction(view, "Board settings");
    await waitFor(() => expect(document.querySelector(".board-settings")).toBeTruthy());
    const dialog = () => document.querySelector<HTMLElement>(".board-settings")!;
    flush(() =>
      fireEvent.click(within(dialog()).getByRole("tab", { name: t("boards.settings.tabShare") })),
    );
    space.refuse.board_update = new ProtocolError("unavailable", "Board update unavailable");
    const addBot = within(dialog()).getByRole<HTMLSelectElement>("combobox", {
      name: t("boards.grants.addBot"),
    });
    flush(() => fireEvent.change(addBot, { target: { value: "b3" } }));
    flush(() =>
      fireEvent.click(within(dialog()).getByRole("button", { name: t("boards.grants.addBot") })),
    );
    await waitFor(() =>
      expect(within(dialog()).getByRole("alert").textContent).toBe(
        t("boards.grants.addBotClaimFailed", { name: "Sage" }),
      ),
    );
    expect(space.boardUpdates).toHaveLength(0);
    expect(space.boardGrants.at(-1)).toEqual({
      board: "board1",
      principal: { kind: "bot", id: "b3" },
      role: "post",
    });
    // The Bot stays a member and the re-read shows its row.
    await waitFor(() =>
      expect(
        [...dialog().querySelectorAll<HTMLElement>(".board-settings__grant")].some((row) =>
          row.textContent?.includes("Sage"),
        ),
      ).toBe(true),
    );
    // Advanced shows the joined Bot as not claiming; saving there can turn it on.
    flush(() =>
      fireEvent.click(
        within(dialog()).getByRole("tab", { name: t("boards.settings.tabSettings") }),
      ),
    );
    const sageSwitch = () =>
      [...dialog().querySelectorAll<HTMLElement>(".board-settings__choice")]
        .find((row) => row.textContent?.includes("Sage"))
        ?.querySelector<HTMLInputElement>('input[type="checkbox"]');
    await waitFor(() => expect(sageSwitch()).toBeTruthy());
    await waitFor(() =>
      expect(within(dialog()).getByRole("button", { name: t("boards.save") })).toBeTruthy(),
    );
    expect(sageSwitch()?.checked).toBe(false);
    space.refuse.board_update = undefined;
    flush(() => fireEvent.click(sageSwitch()!));
    flush(() => fireEvent.click(within(dialog()).getByRole("button", { name: t("boards.save") })));
    await waitFor(() => expect(space.boardUpdates.at(-1)?.claimants).toEqual(["b2", "b3"]));
  });

  it("clears an armed delete when the reader opens another Board", async () => {
    space.boards = [boardFixture(), boardFixture({ board: "board2", name: "Second Board" })];
    const view = renderApp();
    await waitFor(() => expect(rosterRow(view, "Launch Board")).toBeTruthy());
    flush(() => fireEvent.click(rosterRow(view, "Launch Board")));
    await waitFor(() => expect(element(view, ".board-view .board-scope__label")).toBeTruthy());
    await boardAction(view, "Delete Board");
    expect(element(view, ".inline-confirm")).toBeTruthy();
    flush(() => fireEvent.click(rosterRow(view, "Second Board")));
    await waitFor(() =>
      expect(element(view, ".board-view .board-scope__label").textContent).toBe("Second Board"),
    );
    expect(view.container.querySelector(".inline-confirm")).toBeNull();
  });

  it("creates, renames, and deletes a Board from the Boards surface", async () => {
    space.extraBots = [space.otherBot];
    const view = renderApp();
    await chooseWorkspace(view, "Boards");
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
    await waitFor(() =>
      expect(element(view, ".board-view .board-scope__label").textContent).toBe("Delivery"),
    );
    await boardAction(view, "Board settings");
    const settings = view.baseElement.querySelector<HTMLFormElement>(".board-settings__form")!;
    const settingsName = settings.querySelector<HTMLInputElement>('input[name="settings_name"]')!;
    flush(() => fireEvent.input(settingsName, { target: { value: "Launch Delivery" } }));
    flush(() => fireEvent.submit(settings));
    await waitFor(() =>
      expect(element(view, ".board-view .board-scope__label").textContent).toBe("Launch Delivery"),
    );
    flush(() => fireEvent.click(button(view, "Close")));
    await waitFor(() => expect(settings.isConnected).toBe(false));
    await boardAction(view, "Delete Board");
    const confirm = await waitFor(() =>
      element<HTMLFieldSetElement>(view, ".board-view__confirm .inline-confirm"),
    );
    flush(() => fireEvent.click(within(confirm).getByRole("button", { name: "Delete Board" })));
    await waitFor(() => expect(space.boardDeletes).toHaveLength(1));
    await waitFor(() =>
      expect(
        [...view.container.querySelectorAll(".roster__name")].map((known) => known.textContent),
      ).not.toContain("Launch Delivery"),
    );
  });

  it("saves a Board description in create and settings and clears it", async () => {
    const view = renderApp();
    await chooseWorkspace(view, "Boards");
    await waitFor(() => expect(button(view, "New Board")).toBeTruthy());
    flush(() => fireEvent.click(button(view, "New Board")));
    const form = view.baseElement.querySelector<HTMLFormElement>(".board-form form")!;
    flush(() =>
      fireEvent.input(form.querySelector<HTMLInputElement>('input[name="board_name"]')!, {
        target: { value: "Delivery" },
      }),
    );
    flush(() =>
      fireEvent.input(form.querySelector<HTMLInputElement>('input[name="board_description"]')!, {
        target: { value: "Ships launch work." },
      }),
    );
    flush(() => fireEvent.submit(form));
    await waitFor(() =>
      expect(space.boardCreates.at(-1)).toMatchObject({
        name: "Delivery",
        description: "Ships launch work.",
      }),
    );

    // The Board head gives its space to the title and the reader's requests;
    // the saved description stays available in Board settings instead of
    // repeating under the name.
    await waitFor(() =>
      expect(element(view, ".board-view .board-scope__label").textContent).toBe("Delivery"),
    );
    expect(view.baseElement.querySelector(".board-view .page__sub")).toBeNull();
    // The Boards list keeps the same line under the name, and a Board without
    // one draws no line at all.
    flush(() => fireEvent.click(element<HTMLButtonElement>(view, ".board-view .page__back")));
    await waitFor(() =>
      expect(element(view, ".boards-page__row-description").textContent).toBe("Ships launch work."),
    );
    await drain();
    flush(() => fireEvent.click(element(view, ".boards-page__row")));
    await waitFor(() =>
      expect(element(view, ".board-view .board-scope__label").textContent).toBe("Delivery"),
    );

    // Emptying the field clears the description through the Space's own flag.
    await boardAction(view, "Board settings");
    await waitFor(() => expect(document.querySelector(".board-settings")).toBeTruthy());
    const description = document.querySelector<HTMLInputElement>('[name="settings_description"]')!;
    expect(description.value).toBe("Ships launch work.");
    flush(() => fireEvent.input(description, { target: { value: "" } }));
    fireEvent.submit(document.querySelector<HTMLFormElement>(".board-settings__form")!);
    await waitFor(() =>
      expect(space.boardUpdates.at(-1)).toMatchObject({ clear_description: true }),
    );
    await waitFor(() =>
      expect(document.querySelector<HTMLInputElement>('[name="settings_description"]')?.value).toBe(
        "",
      ),
    );
  });

  it("keeps a failed Board list with a Retry that recovers", async () => {
    space.boards = [boardFixture()];
    space.refuse.board_list = new ProtocolError("unavailable", "Board list unavailable");
    const view = renderApp();
    await chooseWorkspace(view, "Boards");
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
    await chooseWorkspace(view, "Boards");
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

  it("shows a personal Board request in the roster and Task, then opens its Task from More", async () => {
    space.boards = [boardFixture()];
    space.groupMessages = [messageFixture("m1", "Prep launch")];
    space.groupThreads = space.groupMessages.map(threadFixture);
    space.tasks = [taskFixture("t1", "m1", "blocked", { active_run: "r1" })];
    space.questions = [questionFixture()];
    const view = renderApp();
    await waitFor(() => expect(rosterRow(view, "Launch Board")).toBeTruthy());
    const inbox = await waitFor(() => element(view, "[data-attention-inbox]"));
    expect(inbox.getAttribute("aria-label")).toBe("Waiting on you");
    expect(inbox.textContent).toBe("");
    expect(rosterRow(view, "Launch Board").textContent).not.toContain("Waiting on you");
    expect(view.container.querySelector("[data-board-requests]")).toBeNull();

    flush(() => fireEvent.click(rosterRow(view, "Launch Board")));
    await waitFor(() => expect(element(view, ".board-view .board-scope__label")).toBeTruthy());
    // The header keeps only the Board and its tabs: no persistent request cue,
    // no bell, and no description repeated under the title.
    expect(view.container.querySelector("[data-board-request-callout]")).toBeNull();
    expect(view.container.querySelector(".board-view .page__sub")).toBeNull();
    expect(
      view.container.querySelector(
        '.board-view [aria-label="Mute notifications"], .board-view [aria-label="Unmute notifications"]',
      ),
    ).toBeNull();
    // One waiting Question still names its request on the Task.
    await waitFor(() => expect(element(view, '[data-task="t1"]')).toBeTruthy());
    const card = element(view, '[data-task="t1"]');
    expect(card.textContent).toContain("Which environment?");

    const menu = await openBoardMore(view);
    const request = within(menu).getByRole("menuitem", { name: "1 waiting on you" });
    expect(request.textContent).toContain("1");
    flush(() => fireEvent.click(request));
    await waitFor(() => expect(taskDialog()).toBeTruthy());
    // A single located request opens its Task directly, never the queue.
    expect(document.querySelector(".board-view__request-list")).toBeNull();
    await waitFor(() =>
      expect(element(view, ".task-dialog__title").textContent).toBe("Prep launch"),
    );

    // Closing the Task returns focus to its lane card.
    const close = document.querySelector<HTMLButtonElement>(".task-dialog__close");
    if (!close) throw new Error("no Close control on the Task card");
    close.focus();
    flush(() => fireEvent.click(close));
    await waitFor(() => expect(document.querySelector(".task-dialog")).toBeNull());
    await waitFor(() => expect(document.activeElement).toBe(element(view, '[data-task="t1"]')));
  });

  it("opens the Space-wide Board inbox and lands on the named Board", async () => {
    space.boards = [boardFixture()];
    space.groupMessages = [messageFixture("m1", "Prep launch")];
    space.groupThreads = space.groupMessages.map(threadFixture);
    space.tasks = [taskFixture("t1", "m1", "blocked", { active_run: "r1" })];
    space.questions = [questionFixture()];
    const view = renderApp();
    await waitFor(() => expect(element(view, "[data-attention-inbox]")).toBeTruthy());
    flush(() => fireEvent.click(element(view, "[data-attention-inbox]")));
    await waitFor(() => expect(element(view, ".board-requests-sheet__board")).toBeTruthy());
    expect(element(view, ".board-requests-sheet__board").textContent).toBe("Launch Board");
    expect(element(view, ".board-requests-sheet__bucket--waiting").textContent).toContain(
      "Launch Board",
    );
    flush(() => fireEvent.click(element(view, '[data-board-request="q1"]')));
    await waitFor(() =>
      expect(element(view, ".board-view .board-scope__label").textContent).toBe("Launch Board"),
    );
    await waitFor(() =>
      expect(element(view, ".task-dialog__title").textContent).toBe("Prep launch"),
    );
  });

  it("makes a Board Task card its own phone history step", async () => {
    mobile();
    space.boards = [boardFixture()];
    space.groupMessages = [messageFixture("m1", "Prep launch")];
    space.groupThreads = space.groupMessages.map(threadFixture);
    space.tasks = [taskFixture("t1", "m1", "ready")];
    const view = renderApp();
    await waitFor(() => expect(rosterRow(view, "Launch Board")).toBeTruthy());
    flush(() => fireEvent.click(rosterRow(view, "Launch Board")));
    await waitFor(() => expect(element(view, ".board-lanes__card")).toBeTruthy());
    flush(() => fireEvent.click(element(view, ".board-lanes__card")));
    await waitFor(() => expect(taskDialog()).toBeTruthy());
    expect(history.state?.nehaDialog).toBe(true);
    expect(history.state?.nehaTaskCard).toBe(true);
    expect(history.state?.view).toBe("board");
    expect(history.state?.boardTask).toBeUndefined();
    history.back();
    await waitFor(() => expect(document.querySelector(".task-dialog")).toBeNull());
    await waitFor(() => expect(element(view, ".board-view__tabs")).toBeTruthy());
    expect(history.state?.nehaTaskCard ?? null).toBeNull();
    expect(history.state?.view).toBe("board");
  });

  it("makes the Board request dialogs phone history steps", async () => {
    mobile();
    space.boards = [boardFixture()];
    space.groupMessages = [messageFixture("m1", "Prep launch"), messageFixture("m2", "Ship it")];
    space.groupThreads = space.groupMessages.map(threadFixture);
    space.tasks = [
      taskFixture("t1", "m1", "blocked", { active_run: "r1" }),
      taskFixture("t2", "m2", "blocked", { active_run: "r2" }),
    ];
    space.questions = [
      questionFixture({ question: "q1", message: "m1", run: "r1" }),
      questionFixture({ question: "q2", message: "m2", run: "r2" }),
    ];
    const view = renderApp();
    await waitFor(() => expect(element(view, "[data-attention-inbox]")).toBeTruthy());

    // The Space-wide inbox is a step over the Chats root, not the app's root.
    flush(() => fireEvent.click(element(view, "[data-attention-inbox]")));
    await waitFor(() => expect(element(view, ".board-requests-sheet__board")).toBeTruthy());
    expect(history.state?.nehaDialog).toBe(true);
    history.back();
    await waitFor(() => expect(document.querySelector(".board-requests-sheet__board")).toBeNull());

    flush(() => fireEvent.click(rosterRow(view, "Launch Board")));
    await waitFor(() => expect(element(view, ".board-view .board-scope__label")).toBeTruthy());
    // Several requests open the Board queue from More instead of one Task.
    await boardRequestAction(view);
    await waitFor(() => expect(element(view, '[data-board-request="q1"]')).toBeTruthy());
    expect(element(view, '[data-board-request="q2"]')).toBeTruthy();
    expect(history.state?.nehaDialog).toBe(true);
    history.back();
    await waitFor(() => expect(document.querySelector(".board-view__request-list")).toBeNull());
    expect(element(view, ".board-view__tabs")).toBeTruthy();

    // Answering from the queue replaces the dialog step, so Back returns to
    // the Board list rather than reopening the request list.
    await boardRequestAction(view);
    await waitFor(() => expect(element(view, '[data-board-request="q1"]')).toBeTruthy());
    flush(() => fireEvent.click(element(view, '[data-board-request="q1"]')));
    await waitFor(() => expect(taskDialog()).toBeTruthy());
    // The Task card succeeds the request queue's step instead of stacking one.
    expect(history.state?.nehaTaskCard).toBe(true);
    expect(history.state?.nehaBoardRequests).toBeUndefined();
    history.back();
    await waitFor(() => expect(document.querySelector(".task-dialog")).toBeNull());
    expect(element(view, ".board-view__tabs")).toBeTruthy();
    expect(history.state?.view).toBe("board");
    history.back();
    await waitFor(() => expect(view.container.querySelector(".board-view")).toBeNull());
  });

  it("unwinds a Space-wide request selection through the Board", async () => {
    mobile();
    space.boards = [boardFixture()];
    space.groupMessages = [messageFixture("m1", "Prep launch")];
    space.groupThreads = space.groupMessages.map(threadFixture);
    space.tasks = [taskFixture("t1", "m1", "blocked", { active_run: "r1" })];
    space.questions = [questionFixture()];
    const view = renderApp();
    await waitFor(() => expect(element(view, "[data-attention-inbox]")).toBeTruthy());
    flush(() => fireEvent.click(element(view, "[data-attention-inbox]")));
    await waitFor(() => expect(element(view, ".board-requests-sheet__board")).toBeTruthy());
    flush(() => fireEvent.click(element(view, '[data-board-request="q1"]')));
    await waitFor(() => expect(taskDialog()).toBeTruthy());
    expect(history.state?.nehaTaskCard).toBe(true);
    expect(history.state?.view).toBe("board");

    history.back();
    await waitFor(() => expect(document.querySelector(".task-dialog")).toBeNull());
    await waitFor(() => expect(element(view, ".board-view__tabs")).toBeTruthy());
    history.back();
    await waitFor(() => expect(view.container.querySelector(".board-view")).toBeNull());
  });

  it("returns focus to a Task card after its dialog closes", async () => {
    desktop();
    space.boards = [boardFixture()];
    space.groupMessages = [messageFixture("m1", "Prep launch")];
    space.groupThreads = space.groupMessages.map(threadFixture);
    space.tasks = [taskFixture("t1", "m1", "ready")];
    const view = renderApp();
    await waitFor(() => expect(rosterRow(view, "Launch Board")).toBeTruthy());
    flush(() => fireEvent.click(rosterRow(view, "Launch Board")));
    await waitFor(() => expect(element(view, '[data-task="t1"]')).toBeTruthy());
    flush(() => fireEvent.click(element(view, '[data-task="t1"]')));
    await waitFor(() => expect(taskDialog()).toBeTruthy());
    // Neither the roster nor the lanes fold away behind the Task card.
    expect(view.container.querySelector(".app--board-docked")).toBeNull();
    expect(element(view, "[data-board-scope-trigger]")).toBeTruthy();

    const close = document.querySelector<HTMLButtonElement>(".task-dialog__close");
    if (!close) throw new Error("no Close control on the Task card");
    close.focus();
    flush(() => fireEvent.click(close));
    await waitFor(() => expect(document.querySelector(".task-dialog")).toBeNull());
    await waitFor(() => expect(document.activeElement).toBe(element(view, '[data-task="t1"]')));
  });

  it("keeps the sparse To start layout tied to the whole Board, not a filter", async () => {
    space.boards = [boardFixture()];
    space.groupMessages = [messageFixture("m1", "Prep launch"), messageFixture("m2", "Ship it")];
    space.groupThreads = space.groupMessages.map(threadFixture);
    space.tasks = [
      taskFixture("t1", "m1", "ready", { tags: ["design"] }),
      taskFixture("t2", "m2", "completed", { tags: ["ops"] }),
    ];
    const view = renderApp();
    await waitFor(() => expect(rosterRow(view, "Launch Board")).toBeTruthy());
    flush(() => fireEvent.click(rosterRow(view, "Launch Board")));
    await waitFor(() =>
      expect(view.container.querySelectorAll(".board-lanes__card")).toHaveLength(2),
    );
    expect(view.container.querySelector(".board-lanes--sparse")).toBeNull();

    flush(() => fireEvent.click(element(view, ".board-lanes__filter-toggle")));
    await waitFor(() =>
      expect(view.container.querySelector(".board-lanes__filter-panel")).toBeTruthy(),
    );
    const design = [...view.container.querySelectorAll<HTMLButtonElement>(".chip")].find(
      (known) => known.textContent?.trim() === "design",
    );
    flush(() => fireEvent.click(design!));
    await waitFor(() =>
      expect(view.container.querySelectorAll(".board-lanes__card")).toHaveLength(1),
    );
    expect(view.container.querySelector(".board-lanes--sparse")).toBeNull();
  });

  it("does not open a Task when its request is answered during the locator read", async () => {
    const root = messageFixture("m1", "Prep launch");
    const asked = messageFixture("m2", "Which environment?", "board1", { thread_id: "m1" });
    space.boards = [boardFixture()];
    space.groupMessages = [root, asked];
    space.groupThreads = [threadFixture(root)];
    // No matching active Run: the question's reply has to be located by its Thread.
    space.tasks = [taskFixture("t1", "m1", "blocked")];
    space.questions = [
      questionFixture({ question: "q1", message: "m2", run: "r1" }),
      questionFixture({ question: "q2", message: "m1", run: "r2" }),
    ];
    const view = renderApp();
    await waitFor(() => expect(rosterRow(view, "Launch Board")).toBeTruthy());
    flush(() => fireEvent.click(rosterRow(view, "Launch Board")));
    await waitFor(() => expect(element(view, ".board-view .board-scope__label")).toBeTruthy());
    await boardRequestAction(view);
    await waitFor(() => expect(element(view, '[data-board-request="q1"]')).toBeTruthy());

    const fake = FakeCommands.current;
    if (!fake) throw new Error("the fake command client is not mounted");
    const original = fake.command.bind(fake);
    let release!: () => void;
    let readStarted!: () => void;
    let readDone!: () => void;
    const gate = new Promise<void>((resolve) => {
      release = resolve;
    });
    const started = new Promise<void>((resolve) => {
      readStarted = resolve;
    });
    const done = new Promise<void>((resolve) => {
      readDone = resolve;
    });
    vi.spyOn(fake, "command").mockImplementation((async (...args: unknown[]) => {
      const input = args[1] as { message?: string } | undefined;
      if (args[0] === "conversation_read" && input?.message === "m2") {
        readStarted();
        await gate;
        const result = await (original as (...call: unknown[]) => Promise<unknown>)(...args);
        readDone();
        return result;
      }
      return (original as (...call: unknown[]) => Promise<unknown>)(...args);
    }) as typeof fake.command);

    flush(() => fireEvent.click(element(view, '[data-board-request="q1"]')));
    await started;
    await fake.command("question_decide", {
      question: "q1",
      decision: { kind: "skipped" },
    });
    await waitFor(() => expect(document.querySelector('[data-board-request="q1"]')).toBeNull());
    release();
    await done;
    await drain();
    expect(document.querySelector(".task-dialog")).toBeNull();
    expect(element(view, '[data-board-request="q2"]')).toBeTruthy();
  });

  it("falls back to the Board request queue when a waiting request has no Task", async () => {
    space.boards = [boardFixture()];
    space.questions = [questionFixture({ message: "m1", run: "r1" })];
    const view = await openBoard();
    const menu = await openBoardMore(view);
    const request = menu.querySelector<HTMLButtonElement>("[data-board-menu-request]");
    expect(request?.getAttribute("aria-label")).toBe("1 waiting on you");
    flush(() => fireEvent.click(request!));
    await waitFor(() => expect(element(view, ".board-view__request-list")).toBeTruthy());
    expect(element(view, '[data-board-request="q1"]')).toBeTruthy();
    expect(element(view, ".board-view__request-notice").textContent).toContain(
      "could not be located",
    );
    expect(document.querySelector(".task-dialog")).toBeNull();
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
    await waitFor(() => expect(document.querySelector(".search-input__field")).toBeTruthy());
    flush(() =>
      fireEvent.input(document.querySelector<HTMLInputElement>(".search-input__field")!, {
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
    await waitFor(() => expect(element(view, ".task-dialog__title")).toBeTruthy());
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
    await waitFor(() => expect(document.querySelector(".search-input__field")).toBeTruthy());
    flush(() =>
      fireEvent.input(document.querySelector<HTMLInputElement>(".search-input__field")!, {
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
    await waitFor(() => expect(element(view, ".task-dialog__title")).toBeTruthy());
    expect(element(view, ".task-dialog__title").textContent).toBe("Prep launch");
    // The Board the BoardView already read resolves the Task card's container
    // even while the Board list read failed.
    await waitFor(() =>
      expect(document.querySelector(".task-dialog__source-name")?.textContent).toBe("Launch Board"),
    );
    expect(document.querySelector(".task-dialog__error-state")).toBeNull();
  });

  it("opens a Board Canvas Search result on the Canvas tab", async () => {
    space.boards = [boardFixture()];
    space.boardCanvases = {
      board1: {
        revision: 1,
        content: "# Plan",
        updated_at: "2026-01-01T08:00:00.000Z",
        updated_by: { kind: "user", id: "u1" },
      },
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
              title: "Launch Board",
              author: { kind: "user", id: "u1" },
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
    await waitFor(() => expect(document.querySelector(".search-input__field")).toBeTruthy());
    flush(() =>
      fireEvent.input(document.querySelector<HTMLInputElement>(".search-input__field")!, {
        target: { value: "plan" },
      }),
    );
    await waitFor(() =>
      expect(document.querySelector(".search__row")?.textContent).toContain("Launch Board"),
    );
    flush(() =>
      fireEvent.click(
        [...document.querySelectorAll<HTMLButtonElement>(".search__row")].find((known) =>
          known.textContent?.includes("Launch Board"),
        )!,
      ),
    );
    await waitFor(() => expect(element(view, ".board-canvas__read").textContent).toContain("Plan"));
    expect(element(view, ".board-view__tabs [aria-selected=true]").textContent).toBe("Canvas");
  });

  it("closes the Task card when Settings opens over the Board", async () => {
    mobile();
    waitingBoard();
    const view = await openBoardTask();
    expect(taskDialog()).toBeTruthy();
    // Leaving for another surface closes the card instead of keeping it
    // underneath Settings with stale contents.
    await openSettingsSection(view, "Preferences");
    await waitFor(() => expect(document.querySelector(".settings")).toBeTruthy());
    await waitFor(() => expect(document.querySelector(".task-dialog")).toBeNull());
    history.back();
    await waitFor(() => expect(document.querySelector(".settings")).toBeNull());
    expect(document.querySelector(".task-dialog")).toBeNull();
    expect(element(view, ".board-view")).toBeTruthy();
  });

  it("opens a Board Task whose Run waits for a takeover from the More menu", async () => {
    space.boards = [boardFixture()];
    space.extraBots = [space.otherBot];
    space.groupMessages = [messageFixture("m1", "Prep launch")];
    space.groupThreads = space.groupMessages.map(threadFixture);
    space.tasks = [taskFixture("t1", "m1", "blocked", { active_run: "r1", claimed_by: "b2" })];
    space.waiting.r1 = {
      reason: "control_request",
      text: "Open the payment window",
      answer: null,
      request: "req1",
    };
    const view = renderApp();
    await waitFor(() => expect(rosterRow(view, "Launch Board")).toBeTruthy());
    flush(() => fireEvent.click(rosterRow(view, "Launch Board")));
    await waitFor(() => expect(element(view, ".board-view .board-scope__label")).toBeTruthy());
    await boardRequestAction(view);
    await waitFor(() =>
      expect(element(view, ".task-dialog__title").textContent).toBe("Prep launch"),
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
    await waitFor(() => expect(element(view, ".board-lanes__card")).toBeTruthy());
    flush(() => fireEvent.click(element(view, ".board-lanes__card")));
    await waitFor(() => expect(taskDialog()).toBeTruthy());
    await waitFor(() =>
      expect(document.querySelector(".task-dialog__title")?.textContent).toBe("Prep launch"),
    );
    const more = document.querySelector<HTMLButtonElement>(".task-dialog__more");
    if (!more) throw new Error("no More control on the Task card");
    flush(() => fireEvent.click(more));
    await waitFor(() => expect(document.querySelector(".task-dialog__menu")).toBeTruthy());
    expect(document.querySelector('[data-task-action="edit"]')).toBeNull();
    expect(document.querySelector('[data-task-action="cancel"]')).toBeNull();
    expect(document.querySelector('[data-task-action="reopen"]')).toBeNull();
    expect(document.querySelector('[data-task-action="open-source"]')).toBeTruthy();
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
      reason: "control_request",
      text: "Open the payment window",
      answer: null,
      request: "req1",
    };
    const view = await openBoardTask();
    await waitFor(() =>
      expect(element(view, ".task-dialog__requests .control-request")).toBeTruthy(),
    );
    flush(() => fireEvent.click(button(view, "View the Screen in the Bot's Chat")));
    await waitFor(() => expect(space.chatOpens).toContain("b2"));
    await waitFor(() => expect(view.container.querySelector(".board-view")).toBeNull());
  });

  it("closes an All Tasks Task card on the phone's Back and stays on All Tasks", async () => {
    mobile();
    space.boards = [boardFixture()];
    space.groupMessages = [messageFixture("m1", "Prep launch")];
    space.groupThreads = space.groupMessages.map(threadFixture);
    space.tasks = [taskFixture("t1", "m1", "ready")];
    const view = renderApp();
    await chooseWorkspace(view, "All Tasks");
    await waitFor(() => expect(element(view, '[data-task="t1"]')).toBeTruthy());
    flush(() => fireEvent.click(element(view, '[data-task="t1"]')));
    await waitFor(() => expect(taskDialog()).toBeTruthy());
    expect(history.state?.nehaTaskCard).toBe(true);
    expect(history.state?.view).toBe("all-tasks");
    expect(view.container.querySelector(".board-view")).toBeNull();
    history.back();
    await waitFor(() => expect(document.querySelector(".task-dialog")).toBeNull());
    await waitFor(() => expect(element(view, ".all-tasks")).toBeTruthy());
    expect(history.state?.view).toBe("all-tasks");
    expect(view.container.querySelector(".board-view")).toBeNull();
  });
  it("opens a Board-name Search result on the Tasks tab", async () => {
    space.boards = [boardFixture({ name: "Launch / 2026" })];
    space.boardCanvases = {
      board1: {
        revision: 1,
        content: "# Plan",
        updated_at: "2026-01-01T08:00:00.000Z",
        updated_by: { kind: "user", id: "u1" },
      },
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
    await waitFor(() => expect(document.querySelector(".search-input__field")).toBeTruthy());
    flush(() =>
      fireEvent.input(document.querySelector<HTMLInputElement>(".search-input__field")!, {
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
    await waitFor(() => expect(element(view, ".board-view .board-scope__label")).toBeTruthy());
    expect(element(view, ".board-view__tabs [aria-selected=true]").textContent).toBe("Tasks");
    expect(view.container.querySelector(".board-canvas")).toBeNull();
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

  it("mutually disarms Archive and Delete on desktop and consolidates actions into the More menu on mobile", async () => {
    space.boards = [boardFixture()];
    const view = await openBoard();
    // Notifications live in More, not as a direct bell in the header.
    expect(
      view.container.querySelector(
        '.board-view [aria-label="Mute notifications"], .board-view [aria-label="Unmute notifications"]',
      ),
    ).toBeNull();
    // Both lifecycle actions live in More, with the danger Delete last.
    const menu = await openBoardMore(view);
    const notifications = menu.querySelector<HTMLButtonElement>("[data-board-menu-notifications]");
    if (!notifications) throw new Error("no Board notifications switch");
    expect(notifications.getAttribute("role")).toBe("menuitemcheckbox");
    expect(notifications.getAttribute("aria-checked")).toBe("true");
    // No request waits, so More offers no Waiting on you action.
    expect(menu.querySelector("[data-board-menu-request]")).toBeNull();
    const items = [...menu.querySelectorAll<HTMLButtonElement>('[role="menuitem"]')];
    expect(items.map((item) => item.textContent?.trim())).toEqual([
      "Board settings",
      "Archive",
      "Delete Board",
    ]);
    expect(items[2]?.classList.contains("action-menu__item--danger")).toBe(true);
    flush(() => fireEvent.click(items[1]!));
    await waitFor(() => expect(menu.isConnected).toBe(false));
    await waitFor(() =>
      expect(view.container.querySelector(".board-view__confirm fieldset")).toBeTruthy(),
    );
    expect(element(view, ".board-view__confirm").textContent).toContain("Archive Launch Board");
    expect(
      [...view.container.querySelectorAll<HTMLButtonElement>(".board-view__actions button")].some(
        (known) => known.textContent?.trim() === "Archive",
      ),
    ).toBe(false);

    // Arming Delete disarms Archive so only one confirmation is visible.
    await boardAction(view, "Delete Board");
    await waitFor(() =>
      expect(element(view, ".board-view__confirm").textContent).toContain("Delete Launch Board"),
    );
    expect(view.container.querySelectorAll(".board-view__confirm fieldset")).toHaveLength(1);

    // On mobile, the header keeps More and hides the inline actions.
    mobile();
    const mobileView = renderApp();
    await waitFor(() => expect(rosterRow(mobileView, "Launch Board")).toBeTruthy());
    flush(() => fireEvent.click(rosterRow(mobileView, "Launch Board")));
    await waitFor(() =>
      expect(element(mobileView, ".board-view .board-scope__label")).toBeTruthy(),
    );
    const mobileActions = element(mobileView, ".board-view__actions");
    expect(
      mobileActions.querySelector('[aria-label="More actions for Launch Board"]'),
    ).toBeTruthy();
    expect(mobileActions.querySelector('[aria-label="Board settings"]')).toBeNull();
    expect(mobileActions.querySelector('[aria-label="Share"]')).toBeNull();
    const mobileMenu = await openBoardMore(mobileView);
    expect(mobileMenu.querySelector("[data-board-menu-notifications]")?.getAttribute("role")).toBe(
      "menuitemcheckbox",
    );
    expect(mobileMenu.querySelector("[data-board-menu-request]")).toBeNull();
    expect(
      [...mobileMenu.querySelectorAll<HTMLButtonElement>('[role="menuitem"]')].map((item) =>
        item.textContent?.trim(),
      ),
    ).toEqual(["Share", "Board settings", "Archive", "Delete Board"]);
  });

  it("keeps the Board notification switch focused and requests available after a refused write", async () => {
    space.boards = [boardFixture()];
    space.groupMessages = [messageFixture("m1", "Prep launch")];
    space.groupThreads = space.groupMessages.map(threadFixture);
    space.tasks = [taskFixture("t1", "m1", "blocked", { active_run: "r1" })];
    space.questions = [questionFixture()];
    const view = await openBoard();
    flush(() => fireEvent.click(tab(view, "Canvas")));
    const menu = await openBoardMore(view);
    const toggle = within(menu).getByRole("menuitemcheckbox", { name: "Board notifications" });
    expect(toggle.getAttribute("aria-checked")).toBe("true");
    toggle.focus();

    // One in-flight write keeps the switch focusable but refuses another flip.
    const release = space.holdCommand("notification_mute");
    try {
      flush(() => fireEvent.click(toggle));
      await waitFor(() => expect(toggle.getAttribute("aria-disabled")).toBe("true"));
      flush(() => fireEvent.click(toggle));
    } finally {
      release();
      await drain();
    }
    await waitFor(() => expect(toggle.getAttribute("aria-disabled")).toBeNull());
    expect(toggle.getAttribute("aria-checked")).toBe("false");
    expect(document.activeElement).toBe(toggle);
    expect(space.notificationMutes).toEqual([
      { scope: { kind: "board", board: "board1" }, muted: true },
    ]);

    // A refused write rolls the switch back instead of claiming it changed.
    space.refuse.notification_mute = new Error("the Space said no");
    flush(() => fireEvent.click(toggle));
    await waitFor(() =>
      expect(element(view, ".board-view__banner").textContent).toBe(
        "The notification setting could not be changed.",
      ),
    );
    await waitFor(() => expect(toggle.getAttribute("aria-checked")).toBe("false"));
    expect(toggle.getAttribute("aria-disabled")).toBeNull();
    expect(document.activeElement).toBe(toggle);
    const request = within(menu).getByRole("menuitem", { name: "1 waiting on you" });
    flush(() => fireEvent.click(request));
    await waitFor(() => expect(taskDialog()).toBeTruthy());
    flush(() => fireEvent.click(element(view, ".task-dialog__close")));
    await waitFor(() => expect(document.activeElement).toBe(element(view, ".board-head__more")));
    expect(tab(view, "Canvas").getAttribute("aria-selected")).toBe("true");
  });

  it("navigates BoardView tabs by keyboard and lists Boards by segmented choice", async () => {
    space.boards = [boardFixture(), boardFixture({ board: "board2", name: "Old", archived: true })];
    const view = await openBoard();
    const tablist = element(view, '.board-view__tabs[role="tablist"]');
    const tasksTab = element(view, "#board-tab-tasks");
    expect(tasksTab.getAttribute("aria-selected")).toBe("true");
    flush(() => fireEvent.keyDown(tablist, { key: "ArrowRight" }));
    await waitFor(() =>
      expect(element(view, "#board-tab-canvas").getAttribute("aria-selected")).toBe("true"),
    );
    flush(() => fireEvent.keyDown(tablist, { key: "End" }));
    await waitFor(() =>
      expect(element(view, "#board-tab-library").getAttribute("aria-selected")).toBe("true"),
    );
    flush(() => fireEvent.keyDown(tablist, { key: "Home" }));
    await waitFor(() =>
      expect(element(view, "#board-tab-tasks").getAttribute("aria-selected")).toBe("true"),
    );

    // The Boards index shows two peer lists of the same page, not two panels,
    // so it wears the segmented choice's pressed state instead of tab roles.
    await chooseWorkspace(view, "Boards");
    const views = await waitFor(() => element<HTMLElement>(view, ".boards-page__views"));
    const active = within(views).getByRole("button", { name: /Active/ });
    const archived = within(views).getByRole("button", { name: /Archived/ });
    expect(active.getAttribute("aria-pressed")).toBe("true");
    expect(archived.getAttribute("aria-pressed")).toBe("false");
    expect(views.querySelector('[role="tab"]')).toBeNull();
    flush(() => fireEvent.click(archived));
    await waitFor(() => expect(archived.getAttribute("aria-pressed")).toBe("true"));
    expect(active.getAttribute("aria-pressed")).toBe("false");
  });

  it("stops active Task Runs, retries failed Tasks, and maps StatePill tones in the Task card", async () => {
    space.extraBots = [space.otherBot];
    space.boards = [boardFixture()];
    space.groupMessages = [
      messageFixture("m1", "Running work"),
      messageFixture("m2", "Broken work"),
      messageFixture("m3", "Blocked work"),
    ];
    space.groupThreads = space.groupMessages.map(threadFixture);
    space.runs.r1 = { status: "running" };
    space.tasks = [
      taskFixture("t1", "m1", "claimed", { active_run: "r1", claimed_by: "b2" }),
      taskFixture("t2", "m2", "failed"),
      taskFixture("t3", "m3", "blocked", { active_run: "r3", claimed_by: "b2" }),
    ];
    const view = await openBoard();
    // Claimed Task -> connected pill + Stop button calling run_stop.
    flush(() =>
      fireEvent.click(
        [...view.container.querySelectorAll<HTMLButtonElement>(".board-lanes__card")].find((row) =>
          row.textContent?.includes("Running work"),
        )!,
      ),
    );
    await waitFor(() => expect(element(view, ".task-dialog .state-pill--connected")).toBeTruthy());
    await taskMenuAction("stop");
    await waitFor(() => expect(space.stoppedRuns).toContain("r1"));
    closeTaskCard();
    await waitFor(() => expect(document.querySelector(".task-dialog")).toBeNull());

    // Blocked Task -> attention pill.
    flush(() =>
      fireEvent.click(
        [...view.container.querySelectorAll<HTMLButtonElement>(".board-lanes__card")].find((row) =>
          row.textContent?.includes("Blocked work"),
        )!,
      ),
    );
    await waitFor(() => expect(element(view, ".task-dialog .state-pill--attention")).toBeTruthy());
    closeTaskCard();
    await waitFor(() => expect(document.querySelector(".task-dialog")).toBeNull());

    // Failed Task -> failed pill; the menu offers Retry (task_reopen) and Cancel.
    flush(() =>
      fireEvent.click(
        [...view.container.querySelectorAll<HTMLButtonElement>(".board-lanes__card")].find((row) =>
          row.textContent?.includes("Broken work"),
        )!,
      ),
    );
    await waitFor(() => expect(element(view, ".task-dialog .state-pill--failed")).toBeTruthy());
    const more = document.querySelector<HTMLButtonElement>(".task-dialog__more");
    if (!more) throw new Error("no More control on the Task card");
    flush(() => fireEvent.click(more));
    await waitFor(() => expect(document.querySelector(".task-dialog__menu")).toBeTruthy());
    expect(document.querySelector('[data-task-action="retry"]')).toBeTruthy();
    expect(document.querySelector('[data-task-action="cancel"]')).toBeTruthy();
    flush(() =>
      fireEvent.click(document.querySelector<HTMLButtonElement>('[data-task-action="retry"]')!),
    );
    await waitFor(() => expect(space.taskReopens).toContain("t2"));
  });

  it("opens a standalone Board and Task Thread from URL deep links and desktop notifications", async () => {
    space.boards = [boardFixture()];
    space.groupMessages = [messageFixture("m1", "Deep link task")];
    space.groupThreads = space.groupMessages.map(threadFixture);
    space.tasks = [taskFixture("t1", "m1", "ready")];

    history.replaceState(null, "", "/?chat=board1&thread=m1");
    const view = renderApp();
    await waitFor(() =>
      expect(element(view, ".board-view .board-scope__label").textContent).toBe("Launch Board"),
    );
    await waitFor(() =>
      expect(element(view, ".task-dialog__title").textContent).toBe("Deep link task"),
    );

    // Desktop notification open also lands directly on the standalone Board Thread.
    let openHandler: ((target: { chat: string; message?: string | null }) => void) | undefined;
    const previousDesktop = window.nehaDesktop;
    window.nehaDesktop = {
      openSpaces: vi.fn(),
      getSpaceLabel: async () => "Space",
      hostedRoot: async () => null,
      openYourSpaces: async () => ({ ok: true }),
      onSpaceAttention: () => () => {},
      onNotificationOpen: (callback) => {
        openHandler = callback;
        return () => {};
      },
    };
    try {
      const desktopView = await openChat();
      await waitFor(() => expect(openHandler).toBeDefined());
      flush(() => openHandler?.({ chat: "board1", message: "m1" }));
      await waitFor(() =>
        expect(element(desktopView, ".board-view .board-scope__label").textContent).toBe(
          "Launch Board",
        ),
      );
      await waitFor(() =>
        expect(element(desktopView, ".task-dialog__title").textContent).toBe("Deep link task"),
      );
    } finally {
      window.nehaDesktop = previousDesktop;
    }
  });

  it("deduplicates the Board Owner in BoardSettingsSheet, syncs claimants on Bot revoke, and uses a neutral archived banner", async () => {
    space.extraBots = [space.otherBot];
    space.boards = [
      boardFixture({
        archived: true,
        claimants: ["b2"],
        members: [
          { member: { kind: "user", id: "u1" }, role: "manage" },
          { member: { kind: "bot", id: "b2" }, added_by: "u1", role: "post" },
        ],
      }),
    ];
    const view = renderApp();
    await chooseWorkspace(view, "Boards");
    const boardsPage = element<HTMLElement>(view, ".boards-page");
    await waitFor(() =>
      expect(within(boardsPage).getByRole("button", { name: /Archived/ })).toBeTruthy(),
    );
    flush(() => fireEvent.click(within(boardsPage).getByRole("button", { name: /Archived/ })));
    await waitFor(() => expect(element(view, ".boards-page__row")).toBeTruthy());
    flush(() => fireEvent.click(element(view, ".boards-page__row")));
    await waitFor(() => expect(element(view, ".board-view .board-scope__label")).toBeTruthy());

    flush(() => fireEvent.click(button(view, "Share")));
    await waitFor(() => expect(document.querySelector(".board-settings")).toBeTruthy());
    // Archived notice is neutral (banner--info), never red banner--error.
    const note = document.querySelector(".board-settings__note")!;
    expect(note.classList.contains("banner--error")).toBe(false);
    expect(note.classList.contains("banner--info")).toBe(true);

    // Owner u1 appears once (the read-only Board Owner row) with no duplicate Remove row.
    const ownerRows = [...document.querySelectorAll<HTMLElement>(".board-settings__grant")].filter(
      (row) => row.textContent?.includes("Ada"),
    );
    expect(ownerRows).toHaveLength(1);
    expect(ownerRows[0]?.querySelector(".board-settings__remove")).toBeNull();

    // Revoking Bot b2 removes it from the Board, so its claiming switch goes
    // with it.
    const dialog = document.querySelector<HTMLElement>(".board-settings")!;
    flush(() => fireEvent.click(within(dialog).getByRole("tab", { name: "Board settings" })));
    const claimantChoice = () =>
      [...document.querySelectorAll<HTMLLabelElement>(".board-settings__choice")].find((label) =>
        label.textContent?.includes("Quill"),
      );
    expect(
      claimantChoice()?.querySelector<HTMLInputElement>('input[type="checkbox"]')?.checked,
    ).toBe(true);
    flush(() => fireEvent.click(within(dialog).getByRole("tab", { name: "Share" })));
    const botRow = [...document.querySelectorAll<HTMLElement>(".board-settings__grant")].find(
      (row) => row.textContent?.includes("Quill"),
    )!;
    flush(() =>
      fireEvent.click(botRow.querySelector<HTMLButtonElement>(".board-settings__remove")!),
    );
    await waitFor(() =>
      expect(document.querySelector(".inline-confirm .btn--danger")).toBeTruthy(),
    );
    flush(() =>
      fireEvent.click(document.querySelector<HTMLButtonElement>(".inline-confirm .btn--danger")!),
    );
    await waitFor(() =>
      expect(space.boardGrantRevokes).toContainEqual({
        board: "board1",
        principal: { kind: "bot", id: "b2" },
      }),
    );
    await waitFor(() => expect(document.querySelector(".inline-confirm")).toBeNull());
    flush(() => fireEvent.click(within(dialog).getByRole("tab", { name: "Board settings" })));
    await waitFor(() => expect(claimantChoice()).toBeUndefined());
  });

  it("offers New Board in Roster +, keeps single active highlight, hides unused filter, and shows Board states", async () => {
    space.boards = [boardFixture({ tags: [] })];
    space.tasks = [taskFixture("t1", "m1", "claimed")];
    const scrollIntoView = vi.fn();
    const originalScroll = HTMLElement.prototype.scrollIntoView;
    HTMLElement.prototype.scrollIntoView = scrollIntoView;
    try {
      const view = renderApp();
      await waitFor(() => expect(rosterRow(view, "Launch Board")).toBeTruthy());
      // No archived Boards -> Active | Archived filter is hidden in Roster.
      expect(view.container.querySelector(".roster__boards-filter")).toBeNull();
      // Claimed Task -> Board row shows Working state (never literal "Tasks").
      await waitFor(() =>
        expect(
          rosterRow(view, "Launch Board").querySelector('[data-board-working="true"]'),
        ).toBeTruthy(),
      );
      expect(rosterRow(view, "Launch Board").textContent).not.toContain("Tasks");

      // A specific Board owns its selected mark, not the Workspace launcher.
      flush(() => fireEvent.click(rosterRow(view, "Launch Board")));
      await waitFor(() => expect(element(view, ".board-view .board-scope__label")).toBeTruthy());
      expect(rosterRow(view, "Launch Board").classList.contains("is-active")).toBe(true);
      expect(rosterRow(view, "Launch Board").getAttribute("aria-current")).toBe("page");
      expect(workspaceTrigger(view).classList.contains("is-active")).toBe(false);
      expect(workspaceTrigger(view).getAttribute("aria-current")).toBeNull();
      await waitFor(() => expect(scrollIntoView).toHaveBeenCalled());

      // Roster + menu offers New Board and opens BoardFormSheet.
      flush(() => fireEvent.click(element(view, '.roster__head [aria-label="New"]')));
      await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeTruthy());
      const newBoardItem = [
        ...document.querySelectorAll<HTMLButtonElement>('[role="menuitem"]'),
      ].find((known) => known.textContent?.includes("New Board"));
      expect(newBoardItem).toBeTruthy();
      flush(() => fireEvent.click(newBoardItem!));
      await waitFor(() => expect(document.querySelector(".board-form")).toBeTruthy());
    } finally {
      HTMLElement.prototype.scrollIntoView = originalScroll;
    }
  });

  it("includes archived Boards in SearchPage and opens their Canvas", async () => {
    space.boards = [boardFixture({ name: "Launch / 2026", archived: true })];
    space.boardCanvases = {
      board1: {
        revision: 1,
        content: "# Q1",
        updated_at: "2026-01-01T08:00:00.000Z",
        updated_by: { kind: "user", id: "u1" },
      },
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
              title: "Launch / 2026",
              author: { kind: "user", id: "u1" },
              snippet: "Q1",
              at: "2026-01-01T08:00:00.000Z",
            },
          ],
        },
      ],
    };
    const view = await openChat();
    flush(() => fireEvent.click(element(view, ".roster__search")));
    await waitFor(() => expect(document.querySelector(".search-input__field")).toBeTruthy());
    flush(() =>
      fireEvent.input(document.querySelector<HTMLInputElement>(".search-input__field")!, {
        target: { value: "plan" },
      }),
    );
    await waitFor(() =>
      expect(document.querySelector(".search__row")?.textContent).toContain("Launch / 2026"),
    );
    flush(() => fireEvent.click(document.querySelector<HTMLButtonElement>(".search__row")!));
    await waitFor(() => expect(element(view, ".board-canvas__read").textContent).toContain("Q1"));
    expect(element(view, ".board-view__tabs [aria-selected=true]").textContent).toBe("Canvas");
  });

  it("renders PageCard and answered QuestionCard in a Task card, closes the page before the card on Back, and guards stale answers", async () => {
    mobile();
    const page = pageOf({ id: "pg1", title: "Release Brief", current_version: 2 });
    space.pages = [page];
    space.boards = [boardFixture()];
    space.groupMessages = [
      messageFixture("m1", "Task One", "board1", {
        card: { kind: "page", input: { page: "pg1", version: 2 } },
      }),
      messageFixture("m1-q", "Ship today?", "board1", {
        reply_to: "m1",
        thread_id: "m1",
        card: { kind: "question", question: "q-internal-secret-id" },
      }),
      messageFixture("m2", "Task Two", "board1"),
    ];
    space.groupThreads = [
      threadFixture(space.groupMessages[0]!),
      threadFixture(space.groupMessages[2]!),
    ];
    space.tasks = [taskFixture("t1", "m1", "ready"), taskFixture("t2", "m2", "ready")];
    space.questions = [
      {
        question: "q-internal-secret-id",
        message: "m1-q",
        run: "r1",
        chat: "board1",
        bot: "b2",
        acting: "u1",
        step: 1,
        index: 0,
        call: "c1",
        input: { text: "Ship today?" },
        decision: { kind: "answered", text: "Yes" },
        answer: "Yes",
        expired: false,
        closed: true,
        expires_at: null,
        seq: "1",
      },
    ];
    const view = await openBoard();
    const clickCard = (name: string) =>
      flush(() =>
        fireEvent.click(
          [...view.container.querySelectorAll<HTMLButtonElement>(".board-lanes__card")].find(
            (row) => row.textContent?.includes(name),
          )!,
        ),
      );
    clickCard("Task One");
    await waitFor(() =>
      expect(element(view, '.task-dialog__page-row[data-page="pg1"]')).toBeTruthy(),
    );
    // Question card renders cleanly without exposing internal question IDs.
    await waitFor(() => expect(element(view, ".task-dialog .question")).toBeTruthy());
    expect(taskDialog().textContent).not.toContain("q-internal-secret-id");

    // Opening the Page row opens the Page layer inside the card; system Back
    // closes the Page first and leaves the Task card open.
    flush(() => fireEvent.click(element(view, '.task-dialog__page-row[data-page="pg1"]')));
    await waitFor(() => expect(document.querySelector(".task-dialog .page-viewer")).toBeTruthy());
    history.back();
    await waitFor(() => expect(document.querySelector(".page-viewer")).toBeNull());
    expect(document.querySelector(".task-dialog")).toBeTruthy();
    // A second Back closes the root Task card.
    history.back();
    await waitFor(() => expect(document.querySelector(".task-dialog")).toBeNull());

    // A late answer for Task One never lands on Task Two's card.
    space.approvals = [
      {
        approval: "a-stale",
        seq: "9",
        chat: "board1",
        thread: "m1",
        run: "r-stale",
        bot: "b2",
        acting: "u1",
        tool: "shell",
        summary: "stale command",
        reason: "rule",
      } as Approval,
    ];
    let releaseStale!: () => void;
    space.holds.approval_list = [new Promise<void>((resolve) => (releaseStale = resolve))];
    clickCard("Task One");
    await waitFor(() =>
      expect(document.querySelector(".task-dialog__title")?.textContent).toBe("Task One"),
    );
    closeTaskCard();
    await waitFor(() => expect(document.querySelector(".task-dialog")).toBeNull());
    space.approvals = [];
    clickCard("Task Two");
    await waitFor(() =>
      expect(document.querySelector(".task-dialog__title")?.textContent).toBe("Task Two"),
    );
    releaseStale();
    await drain();
    await waitFor(() => expect(document.querySelector(".task-dialog")).toBeTruthy());
    expect(document.querySelector(".task-dialog__requests")).toBeNull();
    expect(taskDialog().textContent).not.toContain("stale command");
  });

  it("filters BoardLibrary by kind and closes its PageViewer on history Back", async () => {
    const page = pageOf({ id: "pg1", title: "Launch plan", current_version: 2 });
    const file = fileOf({ id: "f1", name: "plan.html" });
    space.pages = [page];
    space.boards = [boardFixture()];
    space.boardLibraries = {
      board1: { pages: [{ ...page, shared: false }], files: [file], pins: [] },
    };
    const view = await openBoard();
    flush(() => fireEvent.click(tab(view, "Library")));
    await waitFor(() => expect(element(view, ".board-library__filters")).toBeTruthy());

    // Filter to Pages only -> Files section disappears.
    const filterButtons = [
      ...view.container.querySelectorAll<HTMLButtonElement>(".board-library__filters button"),
    ];
    flush(() =>
      fireEvent.click(filterButtons.find((known) => known.textContent?.includes("Pages"))!),
    );
    await waitFor(() => expect(view.container.querySelector(".board-library__files")).toBeNull());
    expect(view.container.querySelector(".board-library__row")).toBeTruthy();

    // Filter to Files only -> Pages section disappears.
    flush(() =>
      fireEvent.click(filterButtons.find((known) => known.textContent?.includes("Files"))!),
    );
    await waitFor(() => expect(view.container.querySelector(".board-library__row")).toBeNull());
    expect(view.container.querySelector(".board-library__files")).toBeTruthy();

    // Back to All -> open PageViewer and close via browser history Back.
    flush(() =>
      fireEvent.click(filterButtons.find((known) => known.textContent?.includes("All"))!),
    );
    await waitFor(() => expect(element(view, ".board-library__row")).toBeTruthy());
    flush(() => fireEvent.click(element(view, ".board-library__row")));
    await waitFor(() => expect(document.querySelector(".page-viewer")).toBeTruthy());
    history.back();
    await waitFor(() => expect(document.querySelector(".page-viewer")).toBeNull());
    // Still on Board Library after closing PageViewer via Back.
    expect(element(view, ".board-library")).toBeTruthy();
  });

  it("handles oversized files, concurrent upload and delete, and live delete events in BoardLibrary", async () => {
    const fileA = fileOf({
      id: "lf1",
      chat: "board1",
      name: "a.txt",
      author: { kind: "user", id: "u1" },
    });
    const fileB = fileOf({
      id: "lf2",
      chat: "board1",
      name: "b.txt",
      author: { kind: "user", id: "u1" },
    });
    const uploaded = fileOf({
      id: "lf3",
      chat: "board1",
      name: "c.txt",
      author: { kind: "user", id: "u1" },
    });
    space.boards = [boardFixture()];
    space.boardLibraries = { board1: { pages: [], files: [fileA, fileB], pins: [] } };

    let releaseUpload!: () => void;
    const uploadSpy = vi.spyOn(api, "uploadFile").mockImplementation(
      (chat) =>
        new Promise((resolve) => {
          releaseUpload = () => {
            space.boardLibraries[chat] = {
              pages: [],
              files: [...(space.boardLibraries[chat]?.files ?? []), uploaded],
              pins: [],
            };
            resolve(uploaded);
          };
        }),
    );

    try {
      const view = await openBoard();
      flush(() => fireEvent.click(tab(view, "Library")));
      await waitFor(() =>
        expect(view.container.querySelectorAll(".board-library__file")).toHaveLength(2),
      );

      // Client-side size check rejects before calling api.uploadFile.
      const input = element<HTMLInputElement>(view, ".board-library__input");
      const oversized = new File(["x"], "too-big.bin", { type: "application/octet-stream" });
      Object.defineProperty(oversized, "size", { value: MAX_FILE_BYTES + 1 });
      flush(() => fireEvent.change(input, { target: { files: [oversized] } }));
      await waitFor(() =>
        expect(element(view, ".board-library__banner").textContent).toContain("100 MB"),
      );
      expect(uploadSpy).not.toHaveBeenCalled();

      // Start an upload, then remove an existing File while the upload is in flight.
      const small = new File(["ok"], "c.txt", { type: "text/plain" });
      flush(() => fireEvent.change(input, { target: { files: [small] } }));
      await waitFor(() => expect(uploadSpy).toHaveBeenCalledTimes(1));
      expect(element<HTMLButtonElement>(view, ".board-library__upload").disabled).toBe(true);

      const rowA = () => element(view, '.board-library__file[data-file="lf1"]');
      flush(() =>
        fireEvent.click(
          rowA().querySelector<HTMLButtonElement>(".board-library__file-actions .btn")!,
        ),
      );
      await waitFor(() => expect(rowA().querySelector(".inline-confirm")).toBeTruthy());
      const confirmButtons = [
        ...rowA().querySelectorAll<HTMLButtonElement>(".inline-confirm__actions button"),
      ];
      flush(() => fireEvent.click(confirmButtons[1]!));
      await waitFor(() =>
        expect(space.boardFileDeletes).toEqual([{ board: "board1", file: "lf1" }]),
      );
      await waitFor(() =>
        expect(view.container.querySelector('.board-library__file[data-file="lf1"]')).toBeNull(),
      );

      // Release the overlapping upload; uploading resets cleanly instead of deadlocking.
      releaseUpload();
      await waitFor(() =>
        expect(view.container.querySelector('.board-library__file[data-file="lf3"]')).toBeTruthy(),
      );
      await waitFor(() =>
        expect(element<HTMLButtonElement>(view, ".board-library__upload").disabled).toBe(false),
      );

      // Live neha.file.deleted from another client refreshes the Library list.
      space.boardLibraries.board1 = {
        pages: [],
        files: [uploaded],
        pins: [],
      };
      record("neha.file.deleted", { file: "lf2", chat: "board1" });
      await waitFor(() =>
        expect(view.container.querySelector('.board-library__file[data-file="lf2"]')).toBeNull(),
      );
      expect(view.container.querySelector('.board-library__file[data-file="lf3"]')).toBeTruthy();
    } finally {
      uploadSpy.mockRestore();
    }
  });

  it("keeps related Tasks inside the same card without adding a phone Back step", async () => {
    mobile();
    space.boards = [boardFixture()];
    space.groupMessages = [
      messageFixture("m0", "Prerequisite work"),
      messageFixture("m1", "Main work"),
    ];
    space.groupThreads = space.groupMessages.map(threadFixture);
    space.tasks = [
      taskFixture("t0", "m0", "completed"),
      taskFixture("t1", "m1", "blocked", { needs: ["t0"] }),
    ];
    const view = await openBoard();
    await waitFor(() => expect(element(view, '[data-task="t1"]')).toBeTruthy());
    flush(() => fireEvent.click(element(view, '[data-task="t1"]')));
    await waitFor(() =>
      expect(document.querySelector(".task-dialog__title")?.textContent).toBe("Main work"),
    );
    await waitFor(() =>
      expect(document.querySelector('.task-dialog__task-link[data-task-id="t0"]')).toBeTruthy(),
    );
    const steps = history.length;
    const entry = history.state;

    // A related Task swaps the card's contents in place.
    flush(() =>
      fireEvent.click(
        document.querySelector<HTMLButtonElement>('.task-dialog__task-link[data-task-id="t0"]')!,
      ),
    );
    await waitFor(() =>
      expect(document.querySelector(".task-dialog__title")?.textContent).toBe("Prerequisite work"),
    );
    expect(history.length).toBe(steps);
    expect(history.state).toEqual(entry);

    // The card's own Back arrow returns to the root Task, then system Back
    // first pops the trail and only a second Back closes the root card.
    const back = document.querySelector<HTMLButtonElement>(".task-dialog__back");
    if (!back) throw new Error("no internal Back on the Task card");
    flush(() => fireEvent.click(back));
    await waitFor(() =>
      expect(document.querySelector(".task-dialog__title")?.textContent).toBe("Main work"),
    );
    expect(history.length).toBe(steps);
    await waitFor(() =>
      expect(document.querySelector('.task-dialog__task-link[data-task-id="t0"]')).toBeTruthy(),
    );
    flush(() =>
      fireEvent.click(
        document.querySelector<HTMLButtonElement>('.task-dialog__task-link[data-task-id="t0"]')!,
      ),
    );
    await waitFor(() =>
      expect(document.querySelector(".task-dialog__title")?.textContent).toBe("Prerequisite work"),
    );
    history.back();
    await waitFor(() =>
      expect(document.querySelector(".task-dialog__title")?.textContent).toBe("Main work"),
    );
    expect(document.querySelector(".task-dialog")).toBeTruthy();
    expect(history.state?.nehaTaskCard).toBe(true);
    history.back();
    await waitFor(() => expect(document.querySelector(".task-dialog")).toBeNull());
    await waitFor(() => expect(element(view, ".board-lanes")).toBeTruthy());
    expect(history.state?.nehaTaskCard ?? null).toBeNull();
  });

  it("replaces the waiting sheet's phone step with a Board Task outcome card", async () => {
    mobile();
    space.boards = [boardFixture()];
    space.groupMessages = [messageFixture("m1", "Prep launch"), messageFixture("m2", "Fix login")];
    space.groupThreads = space.groupMessages.map(threadFixture);
    space.tasks = [
      taskFixture("t1", "m1", "completed"),
      taskFixture("t2", "m2", "blocked", { active_run: "r2" }),
    ];
    space.questions = [questionFixture({ question: "q2", message: "m2", run: "r2" })];
    space.recentOutcomes = [taskOutcome()];
    const view = renderApp();
    await waitFor(() => expect(element(view, "[data-attention-inbox]")).toBeTruthy());
    flush(() => fireEvent.click(element(view, "[data-attention-inbox]")));
    await waitFor(() => expect(document.querySelector("[data-completed-task=t1]")).toBeTruthy());
    expect(history.state?.nehaBoardInbox).toBe(true);
    const row = document.querySelector<HTMLElement>("[data-completed-task=t1]")!;
    flush(() => fireEvent.click(within(row).getByRole("button", { name: "Open task" })));
    await waitFor(() => expect(document.querySelector(".task-dialog")).toBeTruthy());
    expect(document.querySelector(".board-requests-sheet")).toBeNull();
    await waitFor(() =>
      expect(document.querySelector(".task-dialog__title")?.textContent).toBe("Prep launch"),
    );
    // No filter closure was supplied on this App-level card path: no note.
    expect(document.querySelector(".task-dialog__outside-filter")).toBeNull();
    // The card takes the sheet's step; no inbox marker or Board step remains.
    expect(history.state?.nehaTaskCard).toBe(true);
    expect(history.state?.nehaDialog).toBe(true);
    expect(history.state?.nehaBoardInbox).toBeUndefined();
    expect(view.container.querySelector(".board-view")).toBeNull();
    history.back();
    await waitFor(() => expect(document.querySelector(".task-dialog")).toBeNull());
    expect(document.querySelector(".board-requests-sheet")).toBeNull();
    expect(view.container.querySelector(".board-view")).toBeNull();
    expect(history.state?.nehaBoardInbox ?? null).toBeNull();
  });

  it("closes the Task card immediately when the session signs out", async () => {
    space.boards = [boardFixture()];
    space.groupMessages = [messageFixture("m1", "Prep launch")];
    space.groupThreads = space.groupMessages.map(threadFixture);
    space.tasks = [taskFixture("t1", "m1", "ready")];
    const view = await openBoard();
    await waitFor(() => expect(element(view, '[data-task="t1"]')).toBeTruthy());
    flush(() => fireEvent.click(element(view, '[data-task="t1"]')));
    await waitFor(() => expect(taskDialog()).toBeTruthy());

    flush(() => fireEvent.click(element(view, ".roster__account")));
    const signOut = await waitFor(() => {
      const found = [...document.querySelectorAll<HTMLElement>('[role="menuitem"]')].find(
        (known) => known.textContent?.trim() === "Sign out",
      );
      if (!found) throw new Error("no Sign out menu item");
      return found;
    });
    flush(() => fireEvent.click(signOut));
    await waitFor(() => expect(view.baseElement.querySelector(".auth")).toBeTruthy());
    expect(document.querySelector(".task-dialog")).toBeNull();
    expect(history.state?.nehaTaskCard ?? null).toBeNull();
  });

  it("shows the filter scope note for a related Task outside the Board's filter and keeps the filter on close", async () => {
    space.boards = [boardFixture()];
    space.groupMessages = [
      messageFixture("m1", "Prep launch"),
      messageFixture("m2", "Activity task"),
    ];
    space.groupThreads = space.groupMessages.map(threadFixture);
    space.tasks = [
      taskFixture("t1", "m1", "waiting", { tags: ["design"], needs: ["t2"] }),
      taskFixture("t2", "m2", "ready", { tags: ["other"] }),
    ];
    const view = await openBoard();
    await waitFor(() =>
      expect(view.container.querySelectorAll(".board-lanes__card")).toHaveLength(2),
    );
    flush(() => fireEvent.click(element(view, ".board-lanes__filter-toggle")));
    await waitFor(() =>
      expect(view.container.querySelector(".board-lanes__filter-panel")).toBeTruthy(),
    );
    const design = [...view.container.querySelectorAll<HTMLButtonElement>(".chip")].find(
      (known) => known.textContent?.trim() === "design",
    );
    flush(() => fireEvent.click(design!));
    await waitFor(() =>
      expect(view.container.querySelectorAll(".board-lanes__card")).toHaveLength(1),
    );

    flush(() => fireEvent.click(element(view, '[data-task="t1"]')));
    await waitFor(() =>
      expect(document.querySelector(".task-dialog__title")?.textContent).toBe("Prep launch"),
    );
    // The opened Task is inside the filter: no scope note.
    expect(document.querySelector(".task-dialog__outside-filter")).toBeNull();

    // Its prerequisite is hidden by the filter, so the related Task's card
    // shows the scope note.
    await waitFor(() =>
      expect(document.querySelector('.task-dialog__task-link[data-task-id="t2"]')).toBeTruthy(),
    );
    flush(() =>
      fireEvent.click(
        document.querySelector<HTMLButtonElement>('.task-dialog__task-link[data-task-id="t2"]')!,
      ),
    );
    await waitFor(() =>
      expect(document.querySelector(".task-dialog__title")?.textContent).toBe("Activity task"),
    );
    const note = await waitFor(() => {
      const found = document.querySelector<HTMLElement>(
        '.task-dialog__outside-filter[data-outside-filter="true"]',
      );
      if (!found) throw new Error("no outside-filter scope note");
      return found;
    });
    expect(note.getAttribute("role")).toBe("note");
    expect(note.textContent).toContain("This task isn't in the current filter results");

    // Internal Back returns to the in-filter Task and its note disappears.
    const back = document.querySelector<HTMLButtonElement>(".task-dialog__back");
    if (!back) throw new Error("no internal Back on the Task card");
    flush(() => fireEvent.click(back));
    await waitFor(() =>
      expect(document.querySelector(".task-dialog__title")?.textContent).toBe("Prep launch"),
    );
    await waitFor(() => expect(document.querySelector(".task-dialog__outside-filter")).toBeNull());

    // Closing returns to the still-filtered Board and focuses the original card.
    closeTaskCard();
    await waitFor(() => expect(document.querySelector(".task-dialog")).toBeNull());
    expect(element(view, ".board-lanes__filter-toggle").getAttribute("aria-label")).toBe(
      "Filtered",
    );
    expect(view.container.querySelectorAll(".board-lanes__card")).toHaveLength(1);
    await waitFor(() => expect(document.activeElement).toBe(element(view, '[data-task="t1"]')));
  });

  it("drops the Task card's Board snapshot once the Board list is ready without that Board", async () => {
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
    await waitFor(() => expect(document.querySelector(".search-input__field")).toBeTruthy());
    flush(() =>
      fireEvent.input(document.querySelector<HTMLInputElement>(".search-input__field")!, {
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
    await waitFor(() =>
      expect(document.querySelector(".task-dialog__title")?.textContent).toBe("Prep launch"),
    );
    await waitFor(() =>
      expect(document.querySelector(".task-dialog__source-name")?.textContent).toBe("Launch Board"),
    );
    expect(document.querySelector(".task-dialog__error-state")).toBeNull();

    // The Board list answers again without this Board (revoked or deleted):
    // the old snapshot must not revive it, not even for the frame while the
    // Space's own answer is still on its way.
    space.refuse.board_list = undefined;
    space.boards = [];
    record("neha.board.grant_revoked", {
      board: "board1",
      principal: { kind: "user", id: "u1" },
    });
    await waitFor(() => expect(document.querySelector(".task-dialog__error-state")).toBeTruthy());
    expect(document.querySelector(".task-dialog__title")?.textContent).toBe("Task unavailable");
    expect(document.querySelector(".task-dialog__source-name")).toBeNull();
    expect(document.querySelector(".task-dialog__composer")).toBeNull();
    expect(document.querySelector(".task-dialog__message")).toBeNull();
    expect(document.querySelector(".task-dialog__outside-filter")).toBeNull();
    expect(document.querySelector(".task-dialog__retry")).toBeTruthy();
  });
});
