import { fireEvent, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { BoardView, Group, Message, TaskView, ThreadSummary } from "@/shared/api";
import { ProtocolError } from "@/shared/api";
import { space } from "@/test/fakeSpace";
import {
  button,
  drain,
  element,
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

// A portaled dialog lives in the document, not the app's container.
function taskForm(): HTMLElement {
  const form = document.querySelector<HTMLElement>(".task-form");
  if (!form) throw new Error("no task form");
  return form;
}

beforeEach(() => {
  localStorage.clear();
});

function groupFixture(overrides: Partial<Group> = {}): Group {
  return {
    id: "g1",
    owner: "u1",
    name: "Launch",
    created: "2026-01-01T00:00:00.000Z",
    members: [
      { member: { kind: "user", id: "u1" }, role: "manage" },
      { member: { kind: "user", id: "u3" }, role: "read" },
      { member: { kind: "bot", id: "b1" }, added_by: "u1", role: "post", subscription: "mentions" },
      { member: { kind: "bot", id: "b2" }, added_by: "u1", role: "post", subscription: "mentions" },
    ],
    status: "idle",
    active_runs: [],
    ...overrides,
  };
}

function messageFixture(id: string, text: string, chat = "g1"): Message {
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
  };
}

function summaryFixture(message: Message): ThreadSummary {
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
    group: "g1",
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

function boardFixture(overrides: Partial<BoardView> = {}): BoardView {
  return {
    board: "board1",
    owner: "u1",
    name: "Launch Board",
    claimants: ["b1", "b2"],
    tags: [],
    created: "2026-01-01T00:00:00.000Z",
    standalone: false,
    members: [],
    archived: false,
    ...overrides,
  };
}

async function openGroup(
  options: { group?: Group; messages?: Message[]; tasks?: TaskView[]; boards?: BoardView[] } = {},
): Promise<View> {
  const messages = options.messages ?? [];
  space.extraBots = [space.otherBot];
  space.groups = [options.group ?? groupFixture()];
  space.groupMessages = messages;
  space.groupThreads = messages.map(summaryFixture);
  space.tasks = options.tasks ?? [];
  space.boards = options.boards ?? [];
  const view = await openChat();
  flush(() => fireEvent.click(rosterRow(view, space.groups[0]?.name ?? "Launch")));
  await waitFor(() =>
    expect(element(view, ".chat__name--group").textContent).toContain(
      space.groups[0]?.name ?? "Launch",
    ),
  );
  await waitFor(() => expect(view.container.querySelector(".chat__loading")).toBeNull());
  await drain();
  return view;
}

function footButton(view: View, label: string): HTMLButtonElement {
  const found = [
    ...view.container.querySelectorAll<HTMLButtonElement>(".roster__foot button"),
  ].find((known) => known.textContent?.trim() === label);
  if (!found) throw new Error(`no ${label} roster foot button`);
  return found;
}

function taskRows(view: View): HTMLElement[] {
  return [...view.container.querySelectorAll<HTMLElement>(".task-list__row")];
}

describe("App Tasks and Boards", () => {
  it("groups the Group Board by state, filters tags and assignee, and opens a Thread", async () => {
    const messages = [
      messageFixture("m1", "Design brief"),
      messageFixture("m2", "Ops task"),
      messageFixture("m3", "Wrap up"),
    ];
    const tasks = [
      taskFixture("t1", "m1", "ready", { assignee: "b1", tags: ["design"] }),
      taskFixture("t2", "m2", "waiting", { assignee: "b2", tags: ["ops"] }),
      taskFixture("t3", "m3", "completed", { tags: ["design"] }),
    ];
    const view = await openGroup({
      group: groupFixture({ board_id: "board1" }),
      messages,
      tasks,
      boards: [boardFixture()],
    });
    flush(() => fireEvent.click(element(view, "#group-view-board")));
    await waitFor(() => expect(taskRows(view)).toHaveLength(3));
    expect(element(view, ".group-board__name").textContent).toBe("Launch Board");
    expect(element(view, ".group-board").textContent).toContain("Ready");
    expect(element(view, ".group-board").textContent).toContain("Waiting");
    expect(element(view, ".group-board").textContent).toContain("Completed");

    flush(() => fireEvent.click(button(view, "design")));
    expect(taskRows(view).map((row) => row.textContent)).toEqual([
      expect.stringContaining("Design brief"),
      expect.stringContaining("Wrap up"),
    ]);
    const reads = space.asked.filter((name) => name === "task_list").length;
    flush(() =>
      fireEvent.change(element<HTMLSelectElement>(view, ".task-list__assignee select"), {
        target: { value: "b1" },
      }),
    );
    expect(taskRows(view)).toHaveLength(1);
    expect(taskRows(view)[0]?.textContent).toContain("Design brief");
    await drain();
    expect(space.asked.filter((name) => name === "task_list")).toHaveLength(reads);

    flush(() => fireEvent.click(button(view, "All tags")));
    expect(button(view, "All tags").getAttribute("aria-pressed")).toBe("true");
    flush(() =>
      fireEvent.change(element<HTMLSelectElement>(view, ".task-list__assignee select"), {
        target: { value: "any" },
      }),
    );
    flush(() => fireEvent.click(element(view, '[aria-label="Open Task: Ops task"]')));
    await waitFor(() => expect(element(view, ".thread-view h2").textContent).toBe("Ops task"));
  });

  it("creates a Task from root text and promotes an existing root without changing it", async () => {
    const root = messageFixture("m1", "Original root text");
    const view = await openGroup({ messages: [root] });
    flush(() => fireEvent.click(button(view, "Create Task")));
    const sheet = taskForm();
    const text = sheet.querySelector<HTMLTextAreaElement>("textarea")!;
    expect(text.value).toBe("Original root text");
    flush(() => fireEvent.input(text, { target: { value: "New task text" } }));
    flush(() =>
      fireEvent.input(sheet.querySelector<HTMLInputElement>('input[name="task_tags"]')!, {
        target: { value: "design, launch" },
      }),
    );
    flush(() =>
      fireEvent.change(sheet.querySelector<HTMLSelectElement>('select[name="task_assignee"]')!, {
        target: { value: "b1" },
      }),
    );
    fireEvent.submit(sheet.querySelector("form")!);
    await waitFor(() => expect(space.taskCreates).toHaveLength(1));
    expect(space.taskCreates[0]).toEqual({
      group: "g1",
      text: "New task text",
      assignee: "b1",
      tags: ["design", "launch"],
      needs: [],
    });
    await waitFor(() => expect(element(view, ".task-card").textContent).toContain("New task text"));
    expect(element(view, ".task-card").textContent).toContain("Ready");
    expect(element(view, ".task-card").textContent).toContain("Scout");
    expect(element(view, ".task-card").textContent).toContain("design");

    flush(() => fireEvent.click(element(view, ".thread-view__back")));
    await waitFor(() => expect(view.container.querySelector(".thread-view")).toBeNull());
    flush(() => fireEvent.click(button(view, "Promote to Task")));
    const promoted = taskForm();
    expect(promoted.querySelector("textarea")).toBeNull();
    expect(promoted.textContent).toContain("Original root text");
    flush(() =>
      fireEvent.input(promoted.querySelector<HTMLInputElement>('input[name="task_tags"]')!, {
        target: { value: "promoted" },
      }),
    );
    flush(() =>
      fireEvent.change(promoted.querySelector<HTMLSelectElement>('select[name="task_assignee"]')!, {
        target: { value: "b2" },
      }),
    );
    fireEvent.submit(promoted.querySelector("form")!);
    await waitFor(() =>
      expect(space.taskPromotes).toEqual([
        { message: "m1", assignee: "b2", tags: ["promoted"], needs: [] },
      ]),
    );
    expect(space.taskUpdates.filter((update) => update.task === "t2")).toEqual([]);
    expect(space.groupMessages.find((message) => message.id === "m1")?.text).toBe(
      "Original root text",
    );
  });

  it("lets a Group manager cancel and the Task owner reopen a completed Task", async () => {
    const group = groupFixture({
      owner: "u2",
      members: [
        { member: { kind: "user", id: "u1" }, role: "manage" },
        { member: { kind: "user", id: "u2" }, role: "manage" },
        {
          member: { kind: "bot", id: "b1" },
          added_by: "u1",
          role: "post",
          subscription: "mentions",
        },
      ],
    });
    const view = await openGroup({
      group,
      messages: [messageFixture("m1", "Cancel me"), messageFixture("m2", "Finished")],
      tasks: [
        taskFixture("t1", "m1", "ready", { owner: "u2" }),
        taskFixture("t2", "m2", "completed"),
      ],
    });
    await waitFor(() => expect(view.container.querySelectorAll(".task-card")).toHaveLength(2));
    const edit = [
      ...view.container.querySelectorAll<HTMLButtonElement>(
        '[data-task="t1"] .task-card__actions button',
      ),
    ].find((known) => known.textContent?.trim() === "Edit Task");
    expect(edit).toBeTruthy();
    flush(() => fireEvent.click(edit!));
    const form = taskForm();
    flush(() =>
      fireEvent.input(form.querySelector<HTMLInputElement>('input[name="task_tags"]')!, {
        target: { value: "urgent" },
      }),
    );
    const need = [...form.querySelectorAll<HTMLLabelElement>("label")].find((label) =>
      label.textContent?.includes("Finished"),
    );
    expect(need).toBeTruthy();
    flush(() => fireEvent.click(need!.querySelector("input")!));
    fireEvent.submit(form.querySelector("form")!);
    await waitFor(() =>
      expect(space.taskUpdates).toContainEqual({ task: "t1", tags: ["urgent"], needs: ["t2"] }),
    );
    flush(() => fireEvent.click(element(view, '[data-task="t1"] .task-card__cancel')));
    // Cancelling asks twice: the first press only shows what it will do.
    expect(space.taskCancels).toEqual([]);
    flush(() => fireEvent.click(element(view, '[data-task="t1"] .inline-confirm .btn--danger')));
    await waitFor(() => expect(space.taskCancels).toEqual(["t1"]));
    await waitFor(() =>
      expect(element(view, '[data-task="t1"] .task-card__state').textContent).toBe("Canceled"),
    );
    const reopen = [
      ...view.container.querySelectorAll<HTMLButtonElement>(
        '[data-task="t2"] .task-card__actions button',
      ),
    ].find((known) => known.textContent?.trim() === "Reopen Task");
    expect(reopen).toBeTruthy();
    flush(() => fireEvent.click(reopen!));
    await waitFor(() => expect(space.taskReopens).toEqual(["t2"]));
    await waitFor(() =>
      expect(element(view, '[data-task="t2"] .task-card__state').textContent).toBe("Ready"),
    );
  });

  it("shows read-only Tasks and Boards without mutation controls", async () => {
    const group = groupFixture({
      owner: "u2",
      members: [
        { member: { kind: "user", id: "u1" }, role: "read" },
        { member: { kind: "user", id: "u2" }, role: "manage" },
        {
          member: { kind: "bot", id: "b1" },
          added_by: "u2",
          role: "post",
          subscription: "mentions",
        },
      ],
    });
    const view = await openGroup({
      group,
      messages: [messageFixture("m1", "Read only Task"), messageFixture("m2", "Plain root")],
      tasks: [taskFixture("t1", "m1", "ready", { owner: "u2" })],
    });
    await waitFor(() => expect(view.container.querySelector(".task-card")).toBeTruthy());
    expect(view.container.querySelector(".task-card__actions")).toBeNull();
    // The turn's bar exists, but a read-only reader gets no Task action in it.
    const turnActions = element(view, '[data-message="m2"] .chat__turn-actions');
    expect(turnActions.textContent).toBe("Reply");
    flush(() => fireEvent.click(element(view, "#group-view-board")));
    await waitFor(() =>
      expect(element(view, ".group-board").textContent).toContain("This Group has no Board"),
    );
    expect(view.container.querySelector(".group-board__actions")).toBeNull();
    expect(view.container.querySelector(".group-board__actions button")).toBeNull();
    expect(view.container.querySelector(".group-board__head")).toBeNull();
  });

  it("creates, attaches, updates, detaches, and deletes a Board", async () => {
    space.groups = [groupFixture()];
    space.extraBots = [space.otherBot];
    const view = await openChat();
    flush(() => fireEvent.click(footButton(view, "Boards")));
    await waitFor(() =>
      expect(element(view, ".boards-page").textContent).toContain("No Boards yet"),
    );
    expect(view.container.querySelector(".boards-page__head .btn--primary")).toBeNull();
    const trigger = button(view, "New Board");
    flush(() => fireEvent.click(trigger));
    let form = element<HTMLElement>(view, ".board-form");
    expect(form.querySelector<HTMLInputElement>('input[type="text"]')?.required).toBe(true);
    expect(form.querySelector<HTMLButtonElement>('button[type="submit"]')?.disabled).toBe(true);
    flush(() => fireEvent.keyDown(form, { key: "Escape" }));
    await waitFor(() => expect(view.baseElement.querySelector(".board-form")).toBeNull());
    expect(document.activeElement).toBe(trigger);

    flush(() => fireEvent.click(trigger));
    form = element<HTMLElement>(view, ".board-form");
    flush(() => fireEvent.click(button(view, "Cancel")));
    await waitFor(() => expect(view.baseElement.querySelector(".board-form")).toBeNull());
    expect(document.activeElement).toBe(trigger);

    flush(() => fireEvent.click(trigger));
    form = element<HTMLElement>(view, ".board-form");
    const fields = form.querySelectorAll<HTMLInputElement>('input[type="text"]');
    flush(() => fireEvent.input(fields[0]!, { target: { value: "Delivery" } }));
    flush(() => fireEvent.input(fields[1]!, { target: { value: "design, launch" } }));
    const quill = [...form.querySelectorAll<HTMLLabelElement>("label")].find((label) =>
      label.textContent?.includes("Quill"),
    );
    expect(quill).toBeTruthy();
    flush(() => fireEvent.click(quill!.querySelector("input")!));
    fireEvent.submit(form.querySelector("form")!);
    await waitFor(() => expect(space.boardCreates).toHaveLength(1));
    expect(space.boardCreates[0]).toEqual({
      name: "Delivery",
      claimants: ["b2"],
      tags: ["design", "launch"],
    });
    await waitFor(() =>
      expect(element(view, ".boards-page__board-row").textContent).toContain("Delivery"),
    );
    expect(document.activeElement).toBe(button(view, "New Board"));
    flush(() =>
      fireEvent.change(element<HTMLSelectElement>(view, ".boards-page__attach select"), {
        target: { value: "g1" },
      }),
    );
    expect(space.groupBoardSets).toEqual([]);
    expect(button(view, "Attach").disabled).toBe(false);
    flush(() => fireEvent.click(button(view, "Attach")));
    await waitFor(() =>
      expect(space.groupBoardSets).toContainEqual({ group: "g1", board: "board1" }),
    );
    await waitFor(() =>
      expect(element(view, ".boards-page__groups").textContent).toContain("Launch"),
    );
    flush(() => fireEvent.click(button(view, "Detach")));
    await waitFor(() => expect(space.groupBoardSets).toContainEqual({ group: "g1", board: null }));

    await waitFor(() => expect(button(view, "Edit Board")).toBeTruthy());
    flush(() => fireEvent.click(button(view, "Edit Board")));
    const edit = element<HTMLElement>(view, ".board-form");
    flush(() =>
      fireEvent.input(edit.querySelector<HTMLInputElement>('input[type="text"]')!, {
        target: { value: "Launch Board" },
      }),
    );
    fireEvent.submit(edit.querySelector("form")!);
    await waitFor(() => expect(space.boardUpdates).toHaveLength(1));
    expect(space.boardUpdates[0]?.name).toBe("Launch Board");
    await waitFor(() =>
      expect(element(view, ".boards-page__detail-head").textContent).toContain("Launch Board"),
    );
    await waitFor(() =>
      expect(document.activeElement).toBe(
        view.container.querySelector('[data-board-edit="board1"]'),
      ),
    );

    flush(() => fireEvent.click(button(view, "Delete Board")));
    expect(space.boardDeletes).toEqual([]);
    flush(() => fireEvent.keyDown(element(view, ".inline-confirm"), { key: "Escape" }));
    await waitFor(() => expect(document.activeElement).toBe(button(view, "Edit Board")));
    flush(() => fireEvent.click(button(view, "Delete Board")));
    flush(() => fireEvent.click(element(view, ".inline-confirm .btn--danger")));
    await waitFor(() => expect(space.boardDeletes).toEqual(["board1"]));
    await waitFor(() =>
      expect(element(view, ".boards-page").textContent).toContain("No Boards yet"),
    );
  });

  it("keeps the Board list error and focuses Retry when refresh after create fails", async () => {
    space.groups = [groupFixture()];
    const view = await openChat();
    flush(() => fireEvent.click(footButton(view, "Boards")));
    await waitFor(() =>
      expect(element(view, ".boards-page").textContent).toContain("No Boards yet"),
    );
    flush(() => fireEvent.click(button(view, "New Board")));
    const form = element<HTMLElement>(view, ".board-form");
    flush(() =>
      fireEvent.input(form.querySelector<HTMLInputElement>('input[type="text"]')!, {
        target: { value: "Delivery" },
      }),
    );
    space.refuse.board_list = new ProtocolError("unavailable", "Board list unavailable");
    fireEvent.submit(form.querySelector("form")!);
    await waitFor(() => expect(space.boardCreates).toHaveLength(1));
    await waitFor(() => expect(view.baseElement.querySelector(".board-form")).toBeNull());
    expect(space.boards).toHaveLength(1);
    expect(element(view, ".boards-page__empty [role=alert]").textContent?.trim()).not.toBe("");
    expect(document.activeElement).toBe(button(view, "Try again"));

    space.refuse.board_list = undefined;
    flush(() => fireEvent.click(button(view, "Try again")));
    await waitFor(() =>
      expect(element(view, ".boards-page__board-row").textContent).toContain("Delivery"),
    );
  });

  it("keeps an ordinary Board list refresh error with Retry", async () => {
    space.boards = [boardFixture()];
    const view = await openChat();
    flush(() => fireEvent.click(footButton(view, "Boards")));
    await waitFor(() => expect(element(view, ".boards-page__board-row")).toBeTruthy());
    let releaseTask = () => {};
    space.holds.task_list = [
      new Promise<void>((resolve) => {
        releaseTask = resolve;
      }),
    ];
    space.refuse.board_list = new ProtocolError("unavailable", "Board list unavailable");
    try {
      record("neha.board.updated", { board: "board1", name: "Launch Board" });
      await waitFor(() => expect(element(view, ".boards-page__empty [role=alert]")).toBeTruthy());
      expect(button(view, "Try again")).toBeTruthy();

      space.refuse.board_list = undefined;
      flush(() => fireEvent.click(button(view, "Try again")));
      await waitFor(() => expect(element(view, ".boards-page__board-row")).toBeTruthy());
    } finally {
      releaseTask();
      delete space.holds.task_list;
    }
  });

  it("lists every readable Task in All Tasks and opens its Group Thread", async () => {
    const second = groupFixture({ id: "g2", name: "Second" });
    space.groups = [groupFixture(), second];
    space.groupMessages = [
      messageFixture("m1", "First task"),
      messageFixture("m2", "Second task", "g2"),
    ];
    space.groupThreads = space.groupMessages.map(summaryFixture);
    space.tasks = [
      taskFixture("t1", "m1", "ready"),
      taskFixture("t2", "m2", "blocked", { group: "g2", thread: "m2" }),
    ];
    space.boards = [boardFixture(), boardFixture({ board: "board2", name: "Second Board" })];
    space.groups[0]!.board_id = "board1";
    space.groups[1]!.board_id = "board2";
    const view = await openChat();
    flush(() => fireEvent.click(footButton(view, "All Tasks")));
    await waitFor(() => expect(taskRows(view)).toHaveLength(2));
    expect(element(view, ".boards-page").textContent).toContain("First task");
    expect(element(view, ".boards-page").textContent).toContain("Second task");
    flush(() => fireEvent.click(element(view, '[aria-label="Open Task: Second task"]')));
    await waitFor(() =>
      expect(element(view, ".chat__name--group").textContent).toContain("Second"),
    );
    await waitFor(() => expect(element(view, ".thread-view h2").textContent).toBe("Second task"));
  });

  it("opens a Task from another attached Group with that Task's Group and Thread", async () => {
    const first = groupFixture({ board_id: "board1" });
    const second = groupFixture({ id: "g2", name: "Second", board_id: "board1" });
    space.groups = [first, second];
    space.groupMessages = [
      messageFixture("m1", "First task"),
      messageFixture("m2", "Second task", "g2"),
    ];
    space.groupThreads = space.groupMessages.map(summaryFixture);
    space.tasks = [
      taskFixture("t1", "m1", "ready"),
      taskFixture("t2", "m2", "blocked", { group: "g2", thread: "m2" }),
    ];
    space.boards = [boardFixture()];
    const view = await openChat();
    flush(() => fireEvent.click(rosterRow(view, "Launch")));
    await waitFor(() =>
      expect(element(view, ".chat__name--group").textContent).toContain("Launch"),
    );
    flush(() => fireEvent.click(element(view, "#group-view-board")));
    await waitFor(() => expect(taskRows(view)).toHaveLength(2));
    expect(element(view, ".group-board").textContent).toContain("Second task");
    flush(() => fireEvent.click(element(view, '[aria-label="Open Task: Second task"]')));
    await waitFor(() =>
      expect(element(view, ".chat__name--group").textContent).toContain("Second"),
    );
    await waitFor(() => expect(element(view, ".thread-view h2").textContent).toBe("Second task"));
  });

  it("removes open All Tasks rows when Read is revoked or the Group is deleted", async () => {
    const first = groupFixture({
      owner: "u2",
      members: [
        { member: { kind: "user", id: "u1" }, role: "read" },
        { member: { kind: "user", id: "u2" }, role: "manage" },
      ],
    });
    const second = groupFixture({
      id: "g2",
      name: "Second",
      owner: "u2",
      members: [
        { member: { kind: "user", id: "u1" }, role: "read" },
        { member: { kind: "user", id: "u2" }, role: "manage" },
      ],
    });
    space.groups = [first, second];
    space.groupMessages = [
      messageFixture("m1", "First task"),
      messageFixture("m2", "Second task", "g2"),
    ];
    space.groupThreads = space.groupMessages.map(summaryFixture);
    space.tasks = [
      taskFixture("t1", "m1", "ready", { owner: "u2" }),
      taskFixture("t2", "m2", "ready", { group: "g2", owner: "u2" }),
    ];
    const view = await openChat();
    flush(() => fireEvent.click(footButton(view, "All Tasks")));
    await waitFor(() => expect(taskRows(view)).toHaveLength(2));

    space.groups = [
      {
        ...first,
        members: first.members.filter(
          (member) => member.member.kind !== "user" || member.member.id !== "u1",
        ),
      },
      second,
    ];
    record("neha.group.grant_revoked", {
      group: "g1",
      principal: { kind: "user", id: "u1" },
    });
    await waitFor(() => expect(taskRows(view)).toHaveLength(1));
    expect(taskRows(view)[0]?.textContent).toContain("Second task");

    space.groups = space.groups.filter((group) => group.id !== "g2");
    space.tasks = space.tasks.filter((task) => task.group !== "g2");
    record("neha.group.deleted", {
      group: "g2",
      deleted_by: "u2",
      members: ["u1", "u2"],
    });
    await waitFor(() => expect(taskRows(view)).toHaveLength(0));
    await waitFor(() =>
      expect(element(view, ".boards-page").textContent).toContain("No readable Tasks yet"),
    );
    const empty = element(view, ".boards-page__empty");
    expect(empty.textContent).toContain("Tasks you can read in your Groups appear here.");
    expect(empty.querySelector("button")).toBeNull();
  });

  it("lets a non-admin Group manager detach a Board owned by someone else", async () => {
    space.account.is_admin = false;
    space.account.role = "member";
    const group = groupFixture({
      owner: "u2",
      board_id: "board1",
      members: [
        { member: { kind: "user", id: "u1" }, role: "manage" },
        { member: { kind: "user", id: "u2" }, role: "manage" },
      ],
    });
    const view = await openGroup({
      group,
      boards: [boardFixture({ owner: "u2" })],
    });
    flush(() => fireEvent.click(element(view, "#group-view-board")));
    await waitFor(() => expect(element(view, ".group-board")).toBeTruthy());
    flush(() => fireEvent.click(button(view, "Detach Board")));
    await waitFor(() => expect(space.groupBoardSets).toContainEqual({ group: "g1", board: null }));
    await waitFor(() =>
      expect(element(view, ".group-board").textContent).toContain("This Group has no Board"),
    );
  });

  it("reassigns a Task and does not post an assignment Message for a tags-only edit", async () => {
    const view = await openGroup({
      messages: [messageFixture("m1", "Reassign me")],
      tasks: [taskFixture("t1", "m1", "ready", { assignee: "b1" })],
    });
    await waitFor(() => expect(view.container.querySelector(".task-card")).toBeTruthy());
    const messagesBefore = space.groupMessages.length;
    flush(() => fireEvent.click(button(view, "Edit Task")));
    let form = taskForm();
    flush(() =>
      fireEvent.change(form.querySelector<HTMLSelectElement>('select[name="task_assignee"]')!, {
        target: { value: "b2" },
      }),
    );
    fireEvent.submit(form.querySelector("form")!);
    await waitFor(() => expect(space.taskUpdates).toContainEqual({ task: "t1", assignee: "b2" }));
    await waitFor(() => expect(element(view, ".task-card").textContent).toContain("Quill"));
    expect(space.groupMessages).toHaveLength(messagesBefore + 1);

    flush(() => fireEvent.click(button(view, "Edit Task")));
    form = taskForm();
    flush(() =>
      fireEvent.input(form.querySelector<HTMLInputElement>('input[name="task_tags"]')!, {
        target: { value: "urgent" },
      }),
    );
    fireEvent.submit(form.querySelector("form")!);
    await waitFor(() => expect(space.taskUpdates).toContainEqual({ task: "t1", tags: ["urgent"] }));
    expect(space.groupMessages).toHaveLength(messagesBefore + 1);
    await waitFor(() => expect(document.querySelector(".task-form")).toBeNull());

    flush(() => fireEvent.click(button(view, "Edit Task")));
    form = taskForm();
    flush(() =>
      fireEvent.change(form.querySelector<HTMLSelectElement>('select[name="task_assignee"]')!, {
        target: { value: "" },
      }),
    );
    fireEvent.submit(form.querySelector("form")!);
    await waitFor(() =>
      expect(space.taskUpdates).toContainEqual({ task: "t1", clear_assignee: true }),
    );
  });

  it("keeps a canceled need visible and removable in the Task editor", async () => {
    const view = await openGroup({
      messages: [messageFixture("m1", "Blocked work"), messageFixture("m2", "Canceled need")],
      tasks: [
        taskFixture("t1", "m1", "waiting", { needs: ["t2"] }),
        taskFixture("t2", "m2", "canceled"),
      ],
    });
    await waitFor(() => expect(view.container.querySelector(".task-card")).toBeTruthy());
    const edit = [
      ...view.container.querySelectorAll<HTMLButtonElement>(
        '[data-task="t1"] .task-card__actions button',
      ),
    ].find((known) => known.textContent?.trim() === "Edit Task");
    expect(edit).toBeTruthy();
    flush(() => fireEvent.click(edit!));
    const form = taskForm();
    const canceled = [...form.querySelectorAll<HTMLLabelElement>("label")].find((label) =>
      label.textContent?.includes("Canceled need"),
    );
    expect(canceled).toBeTruthy();
    const checkbox = canceled!.querySelector<HTMLInputElement>('input[type="checkbox"]')!;
    expect(checkbox.checked).toBe(true);
    flush(() => fireEvent.click(checkbox));
    fireEvent.submit(form.querySelector("form")!);
    await waitFor(() => expect(space.taskUpdates).toContainEqual({ task: "t1", needs: [] }));
    await waitFor(() =>
      expect(element(view, '[data-task="t1"]').textContent).toContain("No needs"),
    );
  });

  it("shows the Group Board error and keeps a no-board empty state", async () => {
    space.refuse.task_list = new ProtocolError("not_found", "Board unavailable");
    const view = await openGroup({
      group: groupFixture({ board_id: "board1" }),
      messages: [messageFixture("m1", "Task")],
      tasks: [taskFixture("t1", "m1", "ready")],
      boards: [boardFixture()],
    });
    flush(() => fireEvent.click(element(view, "#group-view-board")));
    await waitFor(() => expect(element(view, ".group-board [role=alert]")).toBeTruthy());
    space.refuse.task_list = undefined;
    flush(() => fireEvent.click(button(view, "Try again")));
    await waitFor(() => expect(taskRows(view)).toHaveLength(1));
  });
});
