// Cross-surface `<App />` shell routing and coordination for standalone Boards:
// roster wiring, Search -> Board landing, Settings/sign-out overlay handoffs,
// All Tasks <-> Board reveal, Space-wide inbox & phone history, URL deep links,
// desktop notifications, and live Space push updates to shell chrome.
// Slice-local Board behavior lives under `src/pages/boards/ui/*.slice.test.tsx`.

import { fireEvent, screen, waitFor, within } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import type {
  Approval,
  BoardTaskOutcome,
  BoardView,
  Message,
  QuestionView,
  SummonAttentionItem,
  TaskView,
  ThreadSummary,
} from "@/shared/api";
import { ProtocolError } from "@/shared/api";
import { fileOf, space } from "@/test/fakeSpace";
import {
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

function waitingBoard(task = taskFixture("t1", "m1", "blocked", { active_run: "r1" })) {
  space.boards = [boardFixture()];
  space.groupMessages = [messageFixture("m1", "Prep launch")];
  space.groupThreads = space.groupMessages.map(threadFixture);
  space.tasks = [task];
}

function taskDialog(): HTMLElement {
  const dialog = document.querySelector<HTMLElement>('[role="dialog"][data-task]');
  if (!dialog) throw new Error("no Task card in the document");
  return dialog;
}

function rosterBoardMenu(view: View, id = "board1"): HTMLElement {
  const panel = view.baseElement.querySelector<HTMLElement>(`[data-board-menu-panel="${id}"]`);
  if (!panel) throw new Error(`no Board row menu for ${id}`);
  return panel;
}

function boardRowMenuLabels(panel: HTMLElement): string[] {
  return within(panel)
    .getAllByRole("menuitem")
    .map((item) => item.textContent?.trim() ?? "");
}

async function openBoard(name = "Launch Board"): Promise<View> {
  const view = renderApp();
  await waitFor(() => expect(rosterRow(view, name)).toBeTruthy());
  flush(() => fireEvent.click(rosterRow(view, name)));
  await waitFor(() =>
    expect(view.container.querySelector("[data-board-scope-trigger]")?.textContent).toContain(name),
  );
  return view;
}

async function openBoardMore(view: View, name = "Launch Board"): Promise<HTMLElement> {
  const boardRegion = view.getByRole("region", { name });
  const trigger = within(boardRegion).getByRole<HTMLButtonElement>("button", {
    name: `More actions for ${name}`,
  });
  flush(() => fireEvent.click(trigger));
  return waitFor(() => {
    const id = trigger.getAttribute("aria-controls");
    const menu = id === null ? null : document.getElementById(id);
    if (!menu) throw new Error("no Board More menu");
    return menu;
  });
}

async function openSearchAndType(view: View, query: string): Promise<HTMLElement> {
  const searchBtn = view.getAllByRole("button", { name: /Search/i })[0]!;
  flush(() => fireEvent.click(searchBtn));
  const dialog = await waitFor(() => within(document.body).getByRole("dialog"));
  const input = dialog.querySelector<HTMLInputElement>("input")!;
  flush(() => fireEvent.input(input, { target: { value: query } }));
  return dialog;
}

async function taskMenuAction(action: string): Promise<void> {
  const more = within(taskDialog()).getByRole<HTMLButtonElement>("button", {
    name: /More actions/,
  });
  flush(() => fireEvent.click(more));
  const item = await waitFor(() => {
    const found = document.querySelector<HTMLButtonElement>(`[data-task-action="${action}"]`);
    if (!found) throw new Error(`no ${action} action in the Task card menu`);
    return found;
  });
  flush(() => fireEvent.click(item));
  await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeNull());
}

describe("standalone Board shell routing and coordination", () => {
  it("opens as its own container with phone Back and notification mute", async () => {
    mobile();
    space.boards = [boardFixture()];
    const view = renderApp();
    await waitFor(() => expect(rosterRow(view, "Launch Board")).toBeTruthy());

    flush(() => fireEvent.click(rosterRow(view, "Launch Board")));
    await waitFor(() =>
      expect(view.container.querySelector("[data-board-scope-trigger]")?.textContent).toContain(
        "Launch Board",
      ),
    );
    expect(history.state?.view).toBe("board");
    expect(history.state?.board).toBe("board1");
    expect(view.getByRole("tab", { name: "Tasks" })).toBeTruthy();
    expect(view.getByRole("tab", { name: "Canvas" })).toBeTruthy();
    expect(view.getByRole("tab", { name: "Library" })).toBeTruthy();

    // Board notification scope flips in place via More menu and calls Space.
    const menu = await openBoardMore(view);
    const notifications = menu.querySelector<HTMLButtonElement>("[data-board-menu-notifications]")!;
    expect(notifications.getAttribute("role")).toBe("menuitemcheckbox");
    expect(notifications.getAttribute("aria-checked")).toBe("true");
    flush(() => fireEvent.click(notifications));
    await waitFor(() =>
      expect(space.notificationMutes).toContainEqual({
        scope: { kind: "board", board: "board1" },
        muted: true,
      }),
    );
    await waitFor(() => expect(notifications.getAttribute("aria-checked")).toBe("false"));
    flush(() => fireEvent.keyDown(document, { key: "Escape" }));
    await waitFor(() => expect(menu.isConnected).toBe(false));

    // Back leaves the Board for the Chats view it was opened from.
    flush(() => fireEvent.click(view.getByRole("button", { name: "All Boards" })));
    await waitFor(() =>
      expect(view.container.querySelector("[data-board-scope-trigger]")).toBeNull(),
    );
  });

  it("manages Boards from their roster row (archive, restore, mute, settings, info) without leaving the Chat", async () => {
    space.boards = [boardFixture()];
    const view = await openChat();
    await waitFor(() => expect(rosterRow(view, "Launch Board")).toBeTruthy());

    // Opening a Board row menu closes an open Bot row menu.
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
    flush(() =>
      fireEvent.contextMenu(rosterRow(view, "Launch Board"), {
        button: 2,
        clientX: 120,
        clientY: 140,
      }),
    );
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
    expect(danger?.previousElementSibling?.tagName).toBe("HR");

    // Open shell Board settings sheet from roster without leaving the Chat.
    flush(() =>
      fireEvent.click(panel.querySelector<HTMLButtonElement>('[data-board-action="settings"]')!),
    );
    const settingsDialog = await waitFor(() => within(document.body).getByRole("dialog"));
    expect(view.getByRole("main").textContent).toContain(space.bot.name);
    flush(() =>
      fireEvent.click(within(settingsDialog).getAllByRole("button", { name: "Close" })[0]!),
    );
    await waitFor(() => expect(settingsDialog.isConnected).toBe(false));

    // Mute from roster row, then verify a refused unmute stays inline and keeps focus.
    const openMenu = async () => {
      flush(() =>
        fireEvent.contextMenu(rosterRow(view, "Launch Board"), {
          button: 2,
          clientX: 100,
          clientY: 100,
        }),
      );
      await waitFor(() => expect(rosterBoardMenu(view)).toBeTruthy());
    };
    await openMenu();
    flush(() =>
      fireEvent.click(
        rosterBoardMenu(view).querySelector<HTMLButtonElement>('[data-board-action="mute"]')!,
      ),
    );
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
    await openMenu();
    await drain();
    const refused = rosterBoardMenu(view).querySelector<HTMLButtonElement>(
      '[data-board-action="mute"]',
    )!;
    flush(() => refused.focus());
    flush(() => fireEvent.click(refused));
    await waitFor(() => expect(within(rosterBoardMenu(view)).getByRole("alert")).toBeTruthy());
    expect(rosterBoardMenu(view).textContent).toContain("Unmute notifications");
    expect(document.activeElement).toBe(refused);
    space.refuse.notification_mute = undefined;

    // Archive from roster row confirms, keeps the Chat, and hides from active list.
    flush(() =>
      fireEvent.click(
        rosterBoardMenu(view).querySelector<HTMLButtonElement>('[data-board-action="archive"]')!,
      ),
    );
    const confirmDialog = await waitFor(() => within(document.body).getByRole("alertdialog"));
    expect(confirmDialog.textContent).toContain("Archive Launch Board?");
    flush(() => fireEvent.click(within(confirmDialog).getByRole("button", { name: "Archive" })));
    await waitFor(() =>
      expect(space.boardArchives.at(-1)).toEqual({ board: "board1", archived: true }),
    );
    await waitFor(() => expect(within(document.body).queryByRole("alertdialog")).toBeNull());
    expect(view.getByRole("main").textContent).toContain(space.bot.name);
    await waitFor(() =>
      expect(view.container.querySelector('[data-board-row="board1"]')).toBeNull(),
    );

    // Switch roster filter to Archived and restore without confirmation.
    const archivedFilter = await waitFor(() => view.getByRole("button", { name: "Archived" }));
    flush(() => fireEvent.click(archivedFilter));
    await waitFor(() => expect(rosterRow(view, "Launch Board")).toBeTruthy());
    await openMenu();
    expect(boardRowMenuLabels(rosterBoardMenu(view))).toEqual([
      "Share",
      "Board settings",
      "Unmute notifications",
      "Restore",
      "Delete Board",
    ]);
    flush(() =>
      fireEvent.click(
        rosterBoardMenu(view).querySelector<HTMLButtonElement>('[data-board-action="restore"]')!,
      ),
    );
    await waitFor(() =>
      expect(space.boardArchives.at(-1)).toEqual({ board: "board1", archived: false }),
    );
    await waitFor(() =>
      expect(view.container.querySelector('[data-board-row="board1"]')).toBeTruthy(),
    );
    view.unmount();

    // A read-only member sees Board information instead of settings.
    space.reset();
    space.boards = [
      boardFixture({
        owner: "u2",
        members: [{ member: { kind: "user", id: "u1" }, role: "read" }],
      }),
    ];
    const readerView = renderApp();
    await waitFor(() => expect(rosterRow(readerView, "Launch Board")).toBeTruthy());
    flush(() => fireEvent.contextMenu(rosterRow(readerView, "Launch Board"), { button: 2 }));
    await waitFor(() => expect(rosterBoardMenu(readerView)).toBeTruthy());
    expect(boardRowMenuLabels(rosterBoardMenu(readerView))).toEqual([
      "Board information",
      "Mute notifications",
    ]);
    flush(() =>
      fireEvent.click(
        rosterBoardMenu(readerView).querySelector<HTMLButtonElement>('[data-board-action="info"]')!,
      ),
    );
    const infoDialog = await waitFor(() => within(document.body).getByRole("dialog"));
    expect(infoDialog.textContent).toContain("Launch Board");
  });

  it("refreshes or leaves the open Board safely when its roster row archives or deletes it", async () => {
    space.boards = [boardFixture()];
    const view = await openBoard();

    // Archiving the currently open Board from its roster row refreshes it into read-only mode.
    flush(() =>
      fireEvent.contextMenu(rosterRow(view, "Launch Board"), {
        button: 2,
        clientX: 80,
        clientY: 80,
      }),
    );
    await waitFor(() => expect(rosterBoardMenu(view)).toBeTruthy());
    flush(() =>
      fireEvent.click(
        rosterBoardMenu(view).querySelector<HTMLButtonElement>('[data-board-action="archive"]')!,
      ),
    );
    const archiveDialog = await waitFor(() => within(document.body).getByRole("alertdialog"));
    flush(() => fireEvent.click(within(archiveDialog).getByRole("button", { name: "Archive" })));
    await waitFor(() =>
      expect(space.boardArchives.at(-1)).toEqual({ board: "board1", archived: true }),
    );
    await waitFor(() =>
      expect(
        within(view.getByRole("region", { name: "Launch Board" })).getByRole("status").textContent,
      ).toContain("archived"),
    );
    expect(view.container.querySelector("[data-board-scope-trigger]")?.textContent).toContain(
      "Launch Board",
    );

    // Deleting the currently open Board from its roster row leaves the Board safely.
    const archivedFilter = await waitFor(() => view.getByRole("button", { name: "Archived" }));
    flush(() => fireEvent.click(archivedFilter));
    await waitFor(() => expect(rosterRow(view, "Launch Board")).toBeTruthy());
    flush(() =>
      fireEvent.contextMenu(rosterRow(view, "Launch Board"), {
        button: 2,
        clientX: 80,
        clientY: 80,
      }),
    );
    await waitFor(() => expect(rosterBoardMenu(view)).toBeTruthy());
    flush(() =>
      fireEvent.click(
        rosterBoardMenu(view).querySelector<HTMLButtonElement>('[data-board-action="delete"]')!,
      ),
    );
    const deleteDialog = await waitFor(() => within(document.body).getByRole("alertdialog"));
    expect(deleteDialog.textContent).toContain("Delete Launch Board?");
    flush(() =>
      fireEvent.click(within(deleteDialog).getByRole("button", { name: "Delete Board" })),
    );
    await waitFor(() => expect(space.boardDeletes).toEqual(["board1"]));
    await waitFor(() =>
      expect(view.container.querySelector("[data-board-scope-trigger]")).toBeNull(),
    );
    expect(view.container.querySelector('[data-board-row="board1"]')).toBeNull();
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
      expect(view.queryByRole("button", { name: "Archived" })).toBeNull();
      await waitFor(() =>
        expect(
          rosterRow(view, "Launch Board").querySelector('[data-board-working="true"]'),
        ).toBeTruthy(),
      );
      expect(rosterRow(view, "Launch Board").textContent).not.toContain("Tasks");

      flush(() => fireEvent.click(rosterRow(view, "Launch Board")));
      await waitFor(() =>
        expect(view.container.querySelector("[data-board-scope-trigger]")).toBeTruthy(),
      );
      expect(rosterRow(view, "Launch Board").getAttribute("aria-current")).toBe("page");
      await waitFor(() => expect(scrollIntoView).toHaveBeenCalled());

      flush(() => fireEvent.click(view.getByRole("button", { name: "New" })));
      const newBoardItem = await waitFor(() =>
        within(document.body).getByRole("menuitem", { name: /New Board/ }),
      );
      flush(() => fireEvent.click(newBoardItem));
      const formDialog = await waitFor(() => within(document.body).getByRole("dialog"));
      expect(formDialog.querySelector('input[name="board_name"]')).toBeTruthy();
    } finally {
      HTMLElement.prototype.scrollIntoView = originalScroll;
    }
  });

  it("routes Board name, Canvas, archived Canvas, Message, and File Search results to the right Board surface", async () => {
    space.boards = [
      boardFixture({ name: "Launch / 2026" }),
      boardFixture({ board: "board2", name: "Old / 2025", archived: true }),
    ];
    space.groupMessages = [messageFixture("m1", "Prep launch")];
    space.groupThreads = space.groupMessages.map(threadFixture);
    space.tasks = [taskFixture("t1", "m1", "ready")];
    space.boardCanvases = {
      board1: {
        revision: 1,
        content: "# Plan",
        updated_at: "2026-01-01T08:00:00.000Z",
        updated_by: { kind: "user", id: "u1" },
      },
      board2: {
        revision: 1,
        content: "# Q1",
        updated_at: "2026-01-01T08:00:00.000Z",
        updated_by: { kind: "user", id: "u1" },
      },
    };
    space.boardLibraries = {
      board1: {
        pages: [],
        files: [fileOf({ id: "lf1", chat: "board1", name: "plan.html" })],
        pins: [],
      },
    };
    space.searchAnswers = {
      launch: {
        groups: [
          {
            kind: "board",
            more: false,
            results: [
              {
                id: "board1",
                place: "board1",
                title: "Launch / 2026",
                at: "2026-01-01T00:00:00.000Z",
              },
            ],
          },
        ],
      },
      canvas: {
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
                snippet: "Plan",
                at: "2026-01-01T08:00:00.000Z",
              },
            ],
          },
        ],
      },
      old: {
        groups: [
          {
            kind: "board",
            more: false,
            results: [
              {
                id: "board2",
                place: "board2",
                title: "Old / 2025",
                author: { kind: "user", id: "u1" },
                snippet: "Q1",
                at: "2026-01-01T08:00:00.000Z",
              },
            ],
          },
        ],
      },
      msg: {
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
      },
      file: {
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
      },
    };

    const scrolledFiles: string[] = [];
    const originalScrollIntoView = HTMLElement.prototype.scrollIntoView;
    HTMLElement.prototype.scrollIntoView = function (this: HTMLElement) {
      if (this.dataset.file) scrolledFiles.push(this.dataset.file);
    };
    try {
      const view = await openChat();

      // 1. Board name result -> opens Board on Tasks tab (not Chat/Group).
      let dialog = await openSearchAndType(view, "launch");
      const nameRow = await waitFor(() =>
        within(dialog).getByRole("option", { name: /Launch \/ 2026/ }),
      );
      flush(() => fireEvent.click(nameRow));
      await waitFor(() =>
        expect(view.container.querySelector("[data-board-scope-trigger]")?.textContent).toContain(
          "Launch / 2026",
        ),
      );
      expect(document.getElementById("board-tab-tasks")?.getAttribute("aria-selected")).toBe(
        "true",
      );

      // 2. Canvas snippet result -> opens Board on Canvas tab.
      dialog = await openSearchAndType(view, "canvas");
      const canvasRow = await waitFor(() =>
        within(dialog).getByRole("option", { name: /Launch \/ 2026/ }),
      );
      flush(() => fireEvent.click(canvasRow));
      await waitFor(() =>
        expect(view.getByRole("region", { name: "Canvas" }).textContent).toContain("Plan"),
      );
      expect(document.getElementById("board-tab-canvas")?.getAttribute("aria-selected")).toBe(
        "true",
      );

      // 3. Archived Board Canvas result -> opens archived Board on Canvas tab.
      dialog = await openSearchAndType(view, "old");
      const oldRow = await waitFor(() =>
        within(dialog).getByRole("option", { name: /Old \/ 2025/ }),
      );
      flush(() => fireEvent.click(oldRow));
      await waitFor(() =>
        expect(view.getByRole("region", { name: "Canvas" }).textContent).toContain("Q1"),
      );
      expect(document.getElementById("board-tab-canvas")?.getAttribute("aria-selected")).toBe(
        "true",
      );

      // 4. Board File result -> opens Board on Library tab and scrolls the File into view.
      dialog = await openSearchAndType(view, "file");
      const fileRow = await waitFor(() =>
        within(dialog).getByRole("option", { name: /plan\.html/ }),
      );
      flush(() => fireEvent.click(fileRow));
      await waitFor(() => expect(scrolledFiles).toEqual(["lf1"]));
      expect(document.getElementById("board-tab-library")?.getAttribute("aria-selected")).toBe(
        "true",
      );

      // 5. Board Message result -> opens Board and the Task card for that Thread.
      dialog = await openSearchAndType(view, "msg");
      const msgRow = await waitFor(() =>
        within(dialog).getByRole("option", { name: /Prep launch/ }),
      );
      flush(() => fireEvent.click(msgRow));
      await waitFor(() =>
        expect(within(taskDialog()).getByRole("heading", { level: 1 }).textContent).toBe(
          "Prep launch",
        ),
      );
      expect(view.container.querySelector("[data-board-scope-trigger]")?.textContent).toContain(
        "Launch / 2026",
      );
    } finally {
      HTMLElement.prototype.scrollIntoView = originalScrollIntoView;
    }
  });

  it("opens a Board Message from Search while the Board list is in flight or unavailable, then drops its snapshot on revocation", async () => {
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

    // Case 1: board_list is still in flight when Search opens the Board Message.
    let release!: () => void;
    space.holds.board_list = [new Promise<void>((resolve) => (release = resolve))];
    const inflightView = await openChat();
    const inflightDialog = await openSearchAndType(inflightView, "launch");
    const inflightRow = await waitFor(() =>
      within(inflightDialog).getByRole("option", { name: /Prep launch/ }),
    );
    flush(() => fireEvent.click(inflightRow));
    await waitFor(() =>
      expect(within(taskDialog()).getByRole("heading", { level: 1 }).textContent).toBe(
        "Prep launch",
      ),
    );
    release();
    await drain();
    inflightView.unmount();
    // The second client is a fresh visit rather than a reload of the Board.
    history.replaceState(null, "", "/");

    // Case 2: board_list failed -> snapshot resolves Board name, then revocation drops it.
    space.refuse.board_list = new ProtocolError("unavailable", "Board list unavailable");
    const view = await openChat();
    const dialog = await openSearchAndType(view, "launch");
    const row = await waitFor(() => within(dialog).getByRole("option", { name: /Prep launch/ }));
    flush(() => fireEvent.click(row));
    await waitFor(() =>
      expect(within(taskDialog()).getByRole("heading", { level: 1 }).textContent).toBe(
        "Prep launch",
      ),
    );
    await waitFor(() => expect(taskDialog().textContent).toContain("Launch Board"));

    space.refuse.board_list = undefined;
    space.boards = [];
    record("neha.board.grant_revoked", {
      board: "board1",
      principal: { kind: "user", id: "u1" },
    });
    await waitFor(() =>
      expect(within(taskDialog()).getByRole("heading", { level: 1 }).textContent).toBe(
        "Task unavailable",
      ),
    );
    expect(taskDialog().querySelector('textarea[name="task_reply"]')).toBeNull();
    expect(within(taskDialog()).getByRole("button", { name: "Try again" })).toBeTruthy();
  });

  it("opens Settings → Permissions from a Board Task's Approval Card and closes the Task card when Settings opens", async () => {
    mobile();
    waitingBoard();
    space.approvals = [approvalFixture({ reason: "rule", rule: "rule1" })];
    const view = await openBoard();
    await waitFor(() => expect(view.container.querySelector('[data-task="t1"]')).toBeTruthy());

    // Opening Settings from an Approval Card closes the Task card and lands on Approvals.
    flush(() =>
      fireEvent.click(view.container.querySelector<HTMLButtonElement>('[data-task="t1"]')!),
    );
    const approvalSettingsBtn = await waitFor(() =>
      within(taskDialog()).getByRole("button", { name: "Approval settings" }),
    );
    flush(() => fireEvent.click(approvalSettingsBtn));
    const approvalsPane = await waitFor(() =>
      within(document.body).getByRole("region", { name: "Approvals" }),
    );
    expect(approvalsPane).toBeTruthy();
    expect(space.decisions).toEqual([]);
    expect(document.querySelector('[role="dialog"][data-task]')).toBeNull();

    history.back();
    await waitFor(() =>
      expect(within(document.body).queryByRole("region", { name: "Approvals" })).toBeNull(),
    );
    expect(view.container.querySelector("[data-board-scope-trigger]")).toBeTruthy();

    // Opening Settings from the shell menu also closes an open Task card.
    flush(() =>
      fireEvent.click(view.container.querySelector<HTMLButtonElement>('[data-task="t1"]')!),
    );
    await waitFor(() => expect(taskDialog()).toBeTruthy());
    await openSettingsSection(view, "Preferences");
    await waitFor(() => expect(document.querySelector('[role="dialog"][data-task]')).toBeNull());
    history.back();
    await waitFor(() =>
      expect(view.container.querySelector("[data-board-scope-trigger]")).toBeTruthy(),
    );
    expect(document.querySelector('[role="dialog"][data-task]')).toBeNull();
  });

  it("opens an All Tasks Board Task card without leaving All Tasks, handles phone Back, and jumps to its Board", async () => {
    mobile();
    space.boards = [boardFixture()];
    space.groupMessages = [messageFixture("m1", "Prep launch"), messageFixture("m2", "Ship it")];
    space.groupThreads = space.groupMessages.map(threadFixture);
    space.tasks = [
      taskFixture("t1", "m1", "ready", { tags: ["design"] }),
      taskFixture("t2", "m2", "ready", { tags: ["ops"] }),
    ];
    const view = renderApp();
    await waitFor(() => expect(rosterRow(view, "Launch Board")).toBeTruthy());
    flush(() => fireEvent.click(rosterRow(view, "Launch Board")));
    await waitFor(() => expect(element(view, "[data-board-scope-trigger]")).toBeTruthy());
    flush(() => fireEvent.click(element(view, "[data-board-scope-trigger]")));
    const allTasks = await waitFor(() => {
      const found = document.querySelector<HTMLButtonElement>('[data-board-scope-item="all"]');
      if (!found) throw new Error("no All Tasks scope item");
      return found;
    });
    flush(() => fireEvent.click(allTasks));
    await waitFor(() =>
      expect(view.container.querySelectorAll("button[data-task]")).toHaveLength(2),
    );

    // Clearing the collapsed All Tasks summary returns focus to this view's own Filter trigger.
    const filterTrigger = view.container.querySelector<HTMLButtonElement>("[data-all-filter]")!;
    flush(() => fireEvent.click(filterTrigger));
    const panel = await waitFor(() => document.getElementById("board-task-filter-panel")!);
    flush(() => fireEvent.click(within(panel).getByRole("button", { name: "design" })));
    await waitFor(() =>
      expect(view.container.querySelectorAll("button[data-task]")).toHaveLength(1),
    );
    filterTrigger.focus();
    flush(() => fireEvent.click(filterTrigger));
    const clearButton = await waitFor(() => view.getByRole("button", { name: "Clear filters" }));
    flush(() => fireEvent.click(clearButton));
    await waitFor(() =>
      expect(view.container.querySelectorAll("button[data-task]")).toHaveLength(2),
    );
    expect(document.activeElement).toBe(filterTrigger);

    // Clicking a Task opens its card over All Tasks; phone Back stays on All Tasks.
    flush(() =>
      fireEvent.click(view.container.querySelector<HTMLButtonElement>('[data-task="t1"]')!),
    );
    await waitFor(() =>
      expect(within(taskDialog()).getByRole("heading", { level: 1 }).textContent).toBe(
        "Prep launch",
      ),
    );
    expect(taskDialog().dataset.task).toBe("t1");
    expect(taskDialog().dataset.sourceKind).toBe("board");
    expect(history.state?.nehaTaskCard).toBe(true);
    expect(history.state?.view).toBe("all-tasks");
    expect(view.container.querySelector("[data-board-scope-trigger]")?.textContent).toContain(
      "All Tasks",
    );

    history.back();
    await waitFor(() => expect(document.querySelector('[role="dialog"][data-task]')).toBeNull());
    expect(history.state?.view).toBe("all-tasks");

    // Reopen and use the explicit source jump to land on the Board and focus the Task card.
    flush(() =>
      fireEvent.click(view.container.querySelector<HTMLButtonElement>('[data-task="t1"]')!),
    );
    await waitFor(() => expect(taskDialog()).toBeTruthy());
    await taskMenuAction("open-source");
    await waitFor(() => expect(document.querySelector('[role="dialog"][data-task]')).toBeNull());
    await waitFor(() =>
      expect(view.container.querySelector("[data-board-scope-trigger]")?.textContent).toContain(
        "Launch Board",
      ),
    );
    await waitFor(() =>
      expect(document.activeElement).toBe(view.container.querySelector('[data-task="t1"]')),
    );
  });

  it("opens the triage deck from the inbox, suspends for a Board Task, and opens outcomes through phone history", async () => {
    mobile();
    space.boards = [boardFixture()];
    space.groupMessages = [
      messageFixture("m1", "Prep launch"),
      messageFixture("m2", "Ship it"),
      messageFixture("m3", "Finished report"),
    ];
    space.groupThreads = space.groupMessages.map(threadFixture);
    space.tasks = [
      taskFixture("t1", "m1", "blocked", { active_run: "r1" }),
      taskFixture("t2", "m2", "blocked", { active_run: "r2" }),
      taskFixture("t3", "m3", "completed"),
    ];
    space.questions = [
      questionFixture({ question: "q1", message: "m1", run: "r1" }),
      questionFixture({ question: "q2", message: "m2", run: "r2" }),
    ];
    space.recentOutcomes = [taskOutcome({ task: "t3", thread: "m3", title: "Finished report" })];
    const view = renderApp();
    const deck = () => screen.queryByRole("dialog", { name: "Needs you" });
    const returnBar = () => view.baseElement.querySelector<HTMLElement>("[data-triage-return]");

    const inboxTrigger = await waitFor(() => {
      const found = view.container.querySelector<HTMLElement>("[data-attention-inbox]");
      if (!found) throw new Error("no inbox trigger");
      return found;
    });
    expect(inboxTrigger.getAttribute("aria-label")).toBe("Needs you: 2 waiting");

    // 1. The deck opens as a phone history step over the Chat.
    flush(() => fireEvent.click(inboxTrigger));
    await waitFor(() => expect(deck()).toBeTruthy());
    await waitFor(() => expect(document.querySelector('[data-triage-card="q1"]')).toBeTruthy());
    expect(history.state?.nehaBoardInbox).toBe(true);

    // 2. Full conversation opens the Board Task while the deck waits behind the return bar.
    flush(() =>
      fireEvent.click(view.baseElement.querySelector<HTMLButtonElement>("[data-triage-full-top]")!),
    );
    await waitFor(() =>
      expect(within(taskDialog()).getByRole("heading", { level: 1 }).textContent).toBe(
        "Prep launch",
      ),
    );
    expect(history.state?.nehaTaskCard).toBe(true);
    await waitFor(() => expect(returnBar()).toBeTruthy());
    await waitFor(() => expect(deck()).toBeNull());

    // The phone's Back returns to the same card in the suspended deck.
    history.back();
    await waitFor(() => expect(deck()).toBeTruthy());
    await waitFor(() => expect(document.querySelector('[data-triage-card="q1"]')).toBeTruthy());
    await waitFor(() => expect(returnBar()).toBeNull());

    // The return bar stays clickable above the Task card's modal layer.
    flush(() =>
      fireEvent.click(view.baseElement.querySelector<HTMLButtonElement>("[data-triage-full-top]")!),
    );
    await waitFor(() =>
      expect(within(taskDialog()).getByRole("heading", { level: 1 }).textContent).toBe(
        "Prep launch",
      ),
    );
    await waitFor(() => expect(returnBar()).toBeTruthy());
    expect(returnBar()?.hasAttribute("data-inert-exempt")).toBe(true);
    flush(() => fireEvent.click(within(returnBar()!).getByRole("button")));
    await waitFor(() => expect(deck()).toBeTruthy());
    expect(document.querySelector("[role='dialog'][data-task]")).toBeNull();
    await waitFor(() => expect(document.querySelector('[data-triage-card="q1"]')).toBeTruthy());

    // 3. Answer both waiting questions to reach the finish card, then open the completed Task.
    flush(() => fireEvent.click(within(deck()!).getByRole("button", { name: /Staging/ })));
    flush(() => fireEvent.click(within(deck()!).getByRole("button", { name: "Send" })));
    await waitFor(() => expect(document.querySelector('[data-triage-card="q2"]')).toBeTruthy(), {
      timeout: 2_000,
    });
    flush(() => fireEvent.click(within(deck()!).getByRole("button", { name: /Staging/ })));
    flush(() => fireEvent.click(within(deck()!).getByRole("button", { name: "Send" })));
    const outcomeRow = await waitFor(
      () => {
        const found = document.querySelector<HTMLElement>('[data-completed-task="t3"]');
        if (!found) throw new Error("no completed outcome row");
        return found;
      },
      { timeout: 2_000 },
    );
    flush(() => fireEvent.click(within(outcomeRow).getByRole("button", { name: "Open task" })));
    await waitFor(() => expect(taskDialog()).toBeTruthy());
    expect(within(taskDialog()).getByRole("heading", { level: 1 }).textContent).toBe(
      "Finished report",
    );
    expect(history.state?.nehaTaskCard).toBe(true);
    expect(history.state?.nehaBoardInbox).toBeUndefined();
    history.back();
    await waitFor(() => expect(document.querySelector('[role="dialog"][data-task]')).toBeNull());
    await waitFor(() => expect(deck()).toBeNull());
    expect(history.state?.nehaBoardInbox ?? null).toBeNull();
  });

  it("opens a Board soft summon's Task card and locates its message without the request queue", async () => {
    space.boards = [boardFixture()];
    space.groupMessages = [
      messageFixture("m1", "Prep launch"),
      messageFixture("m2", "Pick a rollout", "board1", {
        thread_id: "m1",
        author: { kind: "bot", id: "b2" },
        seq: "m2",
        at: "2026-01-01T09:05:00.000Z",
      }),
    ];
    space.groupThreads = [threadFixture(space.groupMessages[0]!)];
    space.tasks = [taskFixture("t1", "m1", "in_progress")];
    const summon: SummonAttentionItem = {
      summon: "s1",
      message: "m2",
      conversation: "board1",
      conversation_kind: "board",
      thread: "m1",
      bot: "b2",
      run: "r1",
      kind: "decision",
      reason: "Pick a rollout",
      users: [],
      tasks: [],
      waiting_on: "u1",
      created_at: "2026-01-01T09:05:00.000Z",
      seq: "2",
    };
    space.attentionSummons = [summon];
    const view = renderApp();
    const inbox = await waitFor(() => {
      const found = view.container.querySelector<HTMLElement>("[data-attention-inbox]");
      if (!found) throw new Error("no inbox trigger");
      return found;
    });
    flush(() => fireEvent.click(inbox));
    const full = await waitFor(() => {
      const card = document.querySelector<HTMLElement>('[data-triage-card="summon:s1"]');
      if (!card) throw new Error("no summon card");
      const found = card.querySelector<HTMLButtonElement>("[data-triage-full-desktop]");
      if (!found) throw new Error("no full conversation button");
      return found;
    });
    flush(() => fireEvent.click(full));
    await waitFor(() => expect(taskDialog()).toBeTruthy());
    await waitFor(() => expect(document.activeElement?.getAttribute("data-message")).toBe("m2"));
    expect(screen.getAllByRole("dialog")).toHaveLength(1);
    expect(screen.queryByRole("dialog", { name: "Needs you" })).toBeNull();
    expect(document.querySelector("[data-board-request]")).toBeNull();
  });

  it("opens a Board soft summon with a task through its Task card and locates the message", async () => {
    space.boards = [boardFixture()];
    space.groupMessages = [
      messageFixture("m1", "Prep launch"),
      messageFixture("m2", "Pick a rollout", "board1", {
        thread_id: "m1",
        author: { kind: "bot", id: "b2" },
        seq: "m2",
        at: "2026-01-01T09:05:00.000Z",
      }),
    ];
    space.groupThreads = [threadFixture(space.groupMessages[0]!)];
    space.tasks = [taskFixture("t1", "m1", "in_progress")];
    space.attentionSummons = [
      {
        summon: "s1",
        message: "m2",
        conversation: "board1",
        conversation_kind: "board",
        thread: "m1",
        bot: "b2",
        run: "r1",
        kind: "decision",
        reason: "Pick a rollout",
        users: [],
        tasks: ["t1"],
        waiting_on: "u1",
        created_at: "2026-01-01T09:05:00.000Z",
        seq: "2",
      },
    ];
    const view = renderApp();
    const inbox = await waitFor(() => {
      const found = view.container.querySelector<HTMLElement>("[data-attention-inbox]");
      if (!found) throw new Error("no inbox trigger");
      return found;
    });
    flush(() => fireEvent.click(inbox));
    const full = await waitFor(() => {
      const card = document.querySelector<HTMLElement>('[data-triage-card="summon:s1"]');
      if (!card) throw new Error("no summon card");
      const found = card.querySelector<HTMLButtonElement>("[data-triage-full-desktop]");
      if (!found) throw new Error("no full conversation button");
      return found;
    });
    flush(() => fireEvent.click(full));
    await waitFor(() => expect(taskDialog()).toBeTruthy());
    await waitFor(() => expect(document.activeElement?.getAttribute("data-message")).toBe("m2"));
    expect(screen.getAllByRole("dialog")).toHaveLength(1);
    expect(document.querySelector("[data-board-request]")).toBeNull();
  });

  it("makes a Board Task card its own phone history step and keeps related Tasks inside the same card", async () => {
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
    await waitFor(() => expect(view.container.querySelector('[data-task="t1"]')).toBeTruthy());

    flush(() =>
      fireEvent.click(view.container.querySelector<HTMLButtonElement>('[data-task="t1"]')!),
    );
    await waitFor(() =>
      expect(within(taskDialog()).getByRole("heading", { level: 1 }).textContent).toBe("Main work"),
    );
    expect(history.state?.nehaDialog).toBe(true);
    expect(history.state?.nehaTaskCard).toBe(true);
    expect(history.state?.view).toBe("board");

    const prereqLink = await waitFor(() => {
      const found = document.querySelector<HTMLButtonElement>('[data-task-id="t0"]');
      if (!found) throw new Error("no prerequisite link");
      return found;
    });
    const steps = history.length;
    const entry = history.state;

    // Following a related Task swaps in place without pushing browser history.
    flush(() => fireEvent.click(prereqLink));
    await waitFor(() =>
      expect(within(taskDialog()).getByRole("heading", { level: 1 }).textContent).toBe(
        "Prerequisite work",
      ),
    );
    expect(history.length).toBe(steps);
    expect(history.state).toEqual(entry);

    // First system Back pops the internal trail; second Back closes the root card.
    history.back();
    await waitFor(() =>
      expect(within(taskDialog()).getByRole("heading", { level: 1 }).textContent).toBe("Main work"),
    );
    expect(history.state?.nehaTaskCard).toBe(true);

    history.back();
    await waitFor(() => expect(document.querySelector('[role="dialog"][data-task]')).toBeNull());
    expect(view.getByRole("tablist")).toBeTruthy();
    expect(history.state?.nehaTaskCard ?? null).toBeNull();
    expect(history.state?.view).toBe("board");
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
      expect(rosterRow(view, space.bot.name).textContent).toContain("Plain hello"),
    );
  });

  it("opens a standalone Board and Task Thread from URL deep links and desktop notifications", async () => {
    space.boards = [boardFixture()];
    space.groupMessages = [messageFixture("m1", "Deep link task")];
    space.groupThreads = space.groupMessages.map(threadFixture);
    space.tasks = [taskFixture("t1", "m1", "ready")];

    history.replaceState(null, "", "/?chat=board1&thread=m1");
    const view = renderApp();
    await waitFor(() =>
      expect(view.container.querySelector("[data-board-scope-trigger]")?.textContent).toContain(
        "Launch Board",
      ),
    );
    await waitFor(() =>
      expect(within(taskDialog()).getByRole("heading", { level: 1 }).textContent).toBe(
        "Deep link task",
      ),
    );
    view.unmount();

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
      history.replaceState(null, "", "/");
      const desktopView = await openChat();
      await waitFor(() => expect(openHandler).toBeDefined());
      flush(() => openHandler?.({ chat: "board1", message: "m1" }));
      await waitFor(() =>
        expect(
          desktopView.container.querySelector("[data-board-scope-trigger]")?.textContent,
        ).toContain("Launch Board"),
      );
      await waitFor(() =>
        expect(within(taskDialog()).getByRole("heading", { level: 1 }).textContent).toBe(
          "Deep link task",
        ),
      );
    } finally {
      window.nehaDesktop = previousDesktop;
    }
  });

  it("closes the Task card immediately when the session signs out", async () => {
    space.boards = [boardFixture()];
    space.groupMessages = [messageFixture("m1", "Prep launch")];
    space.groupThreads = space.groupMessages.map(threadFixture);
    space.tasks = [taskFixture("t1", "m1", "ready")];
    const view = await openBoard();
    await waitFor(() => expect(view.container.querySelector('[data-task="t1"]')).toBeTruthy());

    flush(() =>
      fireEvent.click(view.container.querySelector<HTMLButtonElement>('[data-task="t1"]')!),
    );
    await waitFor(() => expect(taskDialog()).toBeTruthy());

    const accountBtn = view.getByRole("button", { name: /Ada/ });
    flush(() => fireEvent.click(accountBtn));
    const signOut = await waitFor(() =>
      within(document.body).getByRole("menuitem", { name: "Sign out" }),
    );
    flush(() => fireEvent.click(signOut));
    await waitFor(() =>
      expect(within(document.body).getByRole("button", { name: /Sign in/i })).toBeTruthy(),
    );
    expect(document.querySelector('[role="dialog"][data-task]')).toBeNull();
    expect(history.state?.nehaTaskCard ?? null).toBeNull();
  });

  it("opens the Bot's Chat from a Board Task's Control request", async () => {
    waitingBoard(taskFixture("t1", "m1", "blocked", { active_run: "r1", claimed_by: "b2" }));
    space.extraBots = [space.otherBot];
    space.runs.r1 = { status: "waiting" };
    space.waiting.r1 = {
      reason: "control_request",
      text: "Open the payment window",
      answer: null,
      request: "req1",
    };
    const view = await openBoard();
    await waitFor(() => expect(view.container.querySelector('[data-task="t1"]')).toBeTruthy());

    flush(() =>
      fireEvent.click(view.container.querySelector<HTMLButtonElement>('[data-task="t1"]')!),
    );
    const viewScreen = await waitFor(() =>
      within(taskDialog()).getByRole("button", { name: "View the Screen in the Bot's Chat" }),
    );
    flush(() => fireEvent.click(viewScreen));
    await waitFor(() => expect(space.chatOpens).toContain("b2"));
    await waitFor(() =>
      expect(view.container.querySelector("[data-board-scope-trigger]")).toBeNull(),
    );
  });
});

describe("inline entity File references inside a Task card", () => {
  const IMAGE_ID = "0190a5b0-1234-7abc-8def-000000000001";
  const PDF_ID = "0190a5b0-1234-7abc-8def-000000000002";

  function taskLayer(): HTMLElement {
    const layer = taskDialog().parentElement;
    if (!layer) throw new Error("no Task card layer");
    return layer;
  }

  function seedBoardWithFileRefs(): void {
    const root = messageFixture("m1", "Task root");
    const bot = messageFixture(
      "m2",
      `See [diagram](neha:file/${IMAGE_ID}) and [spec](neha:file/${PDF_ID}).`,
      "board1",
      {
        author: { kind: "bot", id: "b1" },
        acting: "u1",
        at: "2026-01-01T09:01:00.000Z",
        seq: "2",
        thread_id: "m1",
      },
    );
    space.boards = [boardFixture()];
    space.tasks = [taskFixture("t1", "m1", "ready")];
    space.groupMessages = [root, bot];
    space.groupThreads = [threadFixture(root)];
    space.files = [
      fileOf({
        id: IMAGE_ID,
        chat: "board1",
        name: "diagram.png",
        media_type: "image/png",
        size: 1200,
      }),
      fileOf({
        id: PDF_ID,
        chat: "board1",
        name: "spec.pdf",
        media_type: "application/pdf",
        size: 2048,
      }),
    ];
  }

  async function openTaskWithFileRefs(view: View): Promise<{
    dialog: HTMLElement;
    imageLink: HTMLButtonElement;
    pdfLink: HTMLButtonElement;
  }> {
    await waitFor(() => expect(view.container.querySelector('[data-task="t1"]')).toBeTruthy());
    await drain();
    const card = view.container.querySelector<HTMLButtonElement>('[data-task="t1"]');
    if (!card) throw new Error("no Task card button");
    flush(() => fireEvent.click(card));
    await waitFor(() => expect(taskDialog()).toBeTruthy());
    const dialog = taskDialog();
    const imageLink = await waitFor(() =>
      within(dialog).getByRole<HTMLButtonElement>("button", { name: /diagram\.png/ }),
    );
    const pdfLink = await waitFor(() =>
      within(dialog).getByRole<HTMLButtonElement>("button", { name: /spec\.pdf/ }),
    );
    return { dialog, imageLink, pdfLink };
  }

  async function openBoardTaskWithFileRefs(): Promise<{
    view: View;
    dialog: HTMLElement;
    imageLink: HTMLButtonElement;
    pdfLink: HTMLButtonElement;
  }> {
    seedBoardWithFileRefs();
    const view = await openChat();
    flush(() => fireEvent.click(rosterRow(view, "Launch Board")));
    await waitFor(() =>
      expect(view.container.querySelector("[data-board-scope-trigger]")?.textContent).toContain(
        "Launch Board",
      ),
    );
    return { view, ...(await openTaskWithFileRefs(view)) };
  }

  async function openMobileBoardTaskWithFileRefs(): Promise<{
    view: View;
    dialog: HTMLElement;
    imageLink: HTMLButtonElement;
    pdfLink: HTMLButtonElement;
  }> {
    mobile();
    seedBoardWithFileRefs();
    const view = renderApp();
    await waitFor(() => expect(rosterRow(view, "Scout")).toBeTruthy());
    flush(() => fireEvent.click(rosterRow(view, "Scout")));
    await waitFor(() => expect(view.container.querySelector("textarea")).toBeTruthy());
    await drain();
    flush(() => fireEvent.click(rosterRow(view, "Launch Board")));
    await waitFor(() =>
      expect(view.container.querySelector("[data-board-scope-trigger]")?.textContent).toContain(
        "Launch Board",
      ),
    );
    return { view, ...(await openTaskWithFileRefs(view)) };
  }

  it("stacks image and PDF previews over the Task card, closes them on Escape first, and restores focus", async () => {
    const { imageLink, pdfLink } = await openBoardTaskWithFileRefs();

    flush(() => fireEvent.click(imageLink));
    const lightbox = await waitFor(() =>
      within(document.body).getByRole<HTMLElement>("dialog", { name: "diagram.png" }),
    );
    expect(taskDialog()).toBeTruthy();
    expect(taskLayer().inert).toBe(true);
    const lightboxLayer = lightbox.parentElement;
    if (!lightboxLayer) throw new Error("no File lightbox layer");
    expect(lightboxLayer.inert).not.toBe(true);
    await waitFor(() => expect(lightboxLayer.contains(document.activeElement)).toBe(true));

    flush(() => fireEvent.keyDown(document, { key: "Escape" }));
    await waitFor(() => expect(lightbox.isConnected).toBe(false));
    expect(taskDialog()).toBeTruthy();
    expect(taskLayer().inert).toBe(false);
    expect(document.activeElement).toBe(imageLink);

    flush(() => fireEvent.click(pdfLink));
    const pdf = await waitFor(() =>
      within(document.body).getByRole<HTMLElement>("dialog", { name: "spec.pdf" }),
    );
    expect(taskDialog()).toBeTruthy();
    expect(taskLayer().inert).toBe(true);
    const pdfLayer = pdf.parentElement;
    if (!pdfLayer) throw new Error("no PDF preview layer");
    expect(pdfLayer.inert).not.toBe(true);
    await waitFor(() => expect(pdfLayer.contains(document.activeElement)).toBe(true));

    flush(() => fireEvent.keyDown(document, { key: "Escape" }));
    await waitFor(() => expect(pdf.isConnected).toBe(false));
    expect(taskDialog()).toBeTruthy();
    expect(taskLayer().inert).toBe(false);
    expect(document.activeElement).toBe(pdfLink);

    flush(() => fireEvent.keyDown(document, { key: "Escape" }));
    await waitFor(() => expect(document.querySelector('[role="dialog"][data-task]')).toBeNull());
  });

  it("closes the preview before the Task card on phone Back and returns to the Task card", async () => {
    const { imageLink } = await openMobileBoardTaskWithFileRefs();

    flush(() => fireEvent.click(imageLink));
    const lightbox = await waitFor(() =>
      within(document.body).getByRole<HTMLElement>("dialog", { name: "diagram.png" }),
    );
    expect(taskDialog()).toBeTruthy();
    expect(history.state?.nehaFileOverlay).toBe(true);
    expect(history.state?.nehaTaskCard).toBe(true);

    history.back();
    await waitFor(() => expect(lightbox.isConnected).toBe(false));
    expect(taskDialog()).toBeTruthy();
    expect(history.state?.nehaTaskCard).toBe(true);
    expect(document.activeElement).toBe(imageLink);

    history.back();
    await waitFor(() => expect(document.querySelector('[role="dialog"][data-task]')).toBeNull());
    expect(history.state?.nehaTaskCard ?? null).toBeNull();
  });

  it("drops the File preview history step on phone Forward after Back closes it", async () => {
    const { imageLink } = await openMobileBoardTaskWithFileRefs();

    flush(() => fireEvent.click(imageLink));
    const lightbox = await waitFor(() =>
      within(document.body).getByRole<HTMLElement>("dialog", { name: "diagram.png" }),
    );
    expect(history.state?.nehaFileOverlay).toBe(true);
    expect(history.state?.nehaTaskCard).toBe(true);

    history.back();
    await waitFor(() => expect(lightbox.isConnected).toBe(false));
    expect(taskDialog()).toBeTruthy();

    const forward = new Promise<void>((resolve) => {
      window.addEventListener("popstate", () => resolve(), { once: true });
    });
    history.forward();
    await forward;
    await waitFor(() => expect(history.state?.nehaFileOverlay ?? null).toBeNull());
    expect(history.state?.nehaFileOverlaySession ?? null).toBeNull();
    expect(history.state?.nehaTaskCard).toBe(true);
    expect(lightbox.isConnected).toBe(false);
    expect(taskDialog()).toBeTruthy();

    // A later preview opens a fresh step instead of skipping the push.
    flush(() => fireEvent.click(imageLink));
    await waitFor(() =>
      expect(
        within(document.body).getByRole<HTMLElement>("dialog", { name: "diagram.png" }),
      ).toBeTruthy(),
    );
    expect(history.state?.nehaFileOverlay).toBe(true);
  });

  it("closes the File preview when the session signs out", async () => {
    const { view, imageLink } = await openBoardTaskWithFileRefs();

    flush(() => fireEvent.click(imageLink));
    await waitFor(() =>
      expect(
        within(document.body).getByRole<HTMLElement>("dialog", { name: "diagram.png" }),
      ).toBeTruthy(),
    );

    const accountBtn = view.getByRole("button", { name: /Ada/ });
    flush(() => fireEvent.click(accountBtn));
    const signOut = await waitFor(() =>
      within(document.body).getByRole("menuitem", { name: "Sign out" }),
    );
    flush(() => fireEvent.click(signOut));
    await waitFor(() =>
      expect(within(document.body).getByRole("button", { name: /Sign in/i })).toBeTruthy(),
    );
    expect(document.querySelector('[role="dialog"][data-task]')).toBeNull();
    expect(within(document.body).queryByRole("dialog", { name: "diagram.png" })).toBeNull();
    expect(view.container.inert).toBe(false);
  });

  it("closes the File preview and its Task card when the screen changes programmatically", async () => {
    seedBoardWithFileRefs();
    space.chats = [space.chat, space.otherChat];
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
      const view = await openChat();
      await waitFor(() => expect(openHandler).toBeDefined());
      flush(() => fireEvent.click(rosterRow(view, "Launch Board")));
      await waitFor(() =>
        expect(view.container.querySelector("[data-board-scope-trigger]")?.textContent).toContain(
          "Launch Board",
        ),
      );
      const { imageLink } = await openTaskWithFileRefs(view);
      flush(() => fireEvent.click(imageLink));
      const lightbox = await waitFor(() =>
        within(document.body).getByRole<HTMLElement>("dialog", { name: "diagram.png" }),
      );
      expect(taskDialog()).toBeTruthy();
      expect(view.container.inert).toBe(true);

      flush(() => openHandler?.({ chat: space.otherChat.id }));
      await waitFor(() => expect(lightbox.isConnected).toBe(false));
      await waitFor(() => expect(document.querySelector('[role="dialog"][data-task]')).toBeNull());
      expect(view.container.inert).toBe(false);
      await waitFor(() =>
        expect(view.container.querySelector("header h1")?.textContent).toContain(
          space.otherBot.name,
        ),
      );
    } finally {
      window.nehaDesktop = previousDesktop;
    }
  });
});
