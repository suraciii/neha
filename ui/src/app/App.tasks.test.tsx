import { fireEvent, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { Bot, Group, Message, TaskView, ThreadSummary } from "@/shared/api";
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
import { chooseWorkspace } from "@/test/workspace";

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

async function openGroup(
  options: { group?: Group; messages?: Message[]; tasks?: TaskView[]; extraBots?: Bot[] } = {},
): Promise<View> {
  const messages = options.messages ?? [];
  space.extraBots = [space.otherBot, ...(options.extraBots ?? [])];
  space.groups = [options.group ?? groupFixture()];
  space.groupMessages = messages;
  space.groupThreads = messages.map(summaryFixture);
  space.tasks = options.tasks ?? [];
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

function taskRows(view: View): HTMLElement[] {
  return [...view.container.querySelectorAll<HTMLElement>(".board-lanes__card")];
}

describe("App Tasks and Boards", () => {
  it("promotes a Group root to a chosen Board, filters Bots by Board, and omits Create Task", async () => {
    const root = messageFixture("m1", "Original root text");
    space.boards = [
      {
        board: "board1",
        owner: "u1",
        name: "Alpha Board",
        claimants: [],
        tags: [],
        created: "2026-01-01T00:00:00.000Z",
        standalone: true,
        members: [{ member: { kind: "bot", id: "b1" }, added_by: "u1", role: "post" }],
        archived: false,
      },
      {
        board: "board2",
        owner: "u1",
        name: "Beta Board",
        claimants: [],
        tags: [],
        created: "2026-01-01T00:00:00.000Z",
        standalone: true,
        members: [{ member: { kind: "bot", id: "b2" }, added_by: "u1", role: "post" }],
        archived: false,
      },
    ];
    const boardTask = taskFixture("board2-existing-task-uuid", "bm1", "ready", {
      group: "board2",
      assignee: "b2",
    });
    const view = await openGroup({ messages: [root], tasks: [boardTask] });
    space.groupThreads.push(
      summaryFixture(messageFixture("bm1", "Prepare train schedule", "board2")),
    );
    // Group root messages no longer offer legacy Create Task.
    expect(
      [...view.container.querySelectorAll("button")].some(
        (known) => known.textContent?.trim() === "Create Task",
      ),
    ).toBe(false);

    flush(() => fireEvent.click(button(view, "Promote to Board")));
    const promoted = taskForm();
    expect(promoted.querySelector("textarea")).toBeNull();
    expect(promoted.textContent).toContain("Original root text");

    const boardSelect = promoted.querySelector<HTMLSelectElement>('select[name="task_board"]')!;
    const assigneeSelect = promoted.querySelector<HTMLSelectElement>(
      'select[name="task_assignee"]',
    )!;
    expect(boardSelect.value).toBe("board1");
    expect([...assigneeSelect.options].map((option) => option.value)).toEqual(["", "b1"]);

    // Switching the target Board refreshes both its Post Bots and its Needs titles.
    flush(() => fireEvent.change(boardSelect, { target: { value: "board2" } }));
    await waitFor(() =>
      expect([...assigneeSelect.options].map((option) => option.value)).toEqual(["", "b2"]),
    );
    await waitFor(() => {
      const needsText = promoted.querySelector(".task-form__needs")?.textContent ?? "";
      expect(needsText).toContain("Prepare train schedule");
      expect(needsText).not.toContain("board2-existing-task-uuid");
    });
    flush(() =>
      fireEvent.input(promoted.querySelector<HTMLInputElement>('input[name="task_tags"]')!, {
        target: { value: "promoted" },
      }),
    );
    flush(() => fireEvent.change(assigneeSelect, { target: { value: "b2" } }));
    fireEvent.submit(promoted.querySelector("form")!);
    await waitFor(() =>
      expect(space.taskPromotes).toEqual([
        { message: "m1", board: "board2", assignee: "b2", tags: ["promoted"], needs: [] },
      ]),
    );
    // Promotion opens the target Board and the new Task's card without altering
    // the Group message.
    await waitFor(() =>
      expect(element(view, ".board-view [data-board-scope-trigger]").textContent).toContain(
        "Beta Board",
      ),
    );
    await waitFor(() => expect(document.querySelector(".task-dialog")).toBeTruthy());
    expect(space.groupMessages.find((message) => message.id === "m1")?.text).toBe(
      "Original root text",
    );
  });

  it("shows an empty state with New Board when promoting without any active writable Board", async () => {
    const root = messageFixture("m1", "Needs a Board");
    space.boards = [
      {
        board: "board-archived",
        owner: "u1",
        name: "Old Board",
        claimants: [],
        tags: [],
        created: "2026-01-01T00:00:00.000Z",
        standalone: true,
        members: [],
        archived: true,
      },
    ];
    const view = await openGroup({ messages: [root] });
    flush(() => fireEvent.click(button(view, "Promote to Board")));
    const sheet = taskForm();
    expect(sheet.querySelector('select[name="task_board"]')).toBeNull();
    expect(sheet.textContent).toContain("No active Board you can post to yet");
    const confirm = sheet.querySelector<HTMLButtonElement>('button[type="submit"]')!;
    expect(confirm.disabled).toBe(true);
    const createBtn = [...sheet.querySelectorAll<HTMLButtonElement>("button")].find(
      (known) => known.textContent?.trim() === "New Board",
    );
    expect(createBtn).toBeTruthy();
    flush(() => fireEvent.click(createBtn!));
    const boardForm = await waitFor(() => {
      const form = document.querySelector<HTMLElement>(".board-form");
      if (!form) throw new Error("no Board form");
      return form;
    });
    flush(() =>
      fireEvent.input(boardForm.querySelector<HTMLInputElement>('input[name="board_name"]')!, {
        target: { value: "Launch Board" },
      }),
    );
    flush(() => fireEvent.submit(boardForm.querySelector("form")!));
    await waitFor(() => expect(document.querySelector(".board-form")).toBeNull());
    await drain();
    // Creating the first Board returns to the promotion form with that Board
    // selected; the promotion keeps its context instead of opening the Board.
    const returned = taskForm();
    const select = returned.querySelector<HTMLSelectElement>('select[name="task_board"]');
    expect(select?.value).toBe(space.boards.at(-1)?.board);
    expect([...select!.options].map((option) => option.textContent?.trim())).toEqual([
      "Launch Board",
    ]);
    expect(view.container.querySelector(".board-view")).toBeNull();
    expect(returned.textContent).toContain("Needs a Board");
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

  it("shows read-only Tasks without mutation controls", async () => {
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
    // The turn's bar exists, but a read-only reader gets no Task action in it;
    // the light copy control is not a Task action.
    const turnActions = element(view, '[data-message="m2"] .chat__turn-actions');
    const reply = turnActions.querySelector<HTMLButtonElement>(".chat__reply");
    expect(reply?.textContent).toBe("");
    expect(reply?.getAttribute("aria-label")).toMatch(/^Reply to /);
    expect(turnActions.querySelector("button:not(.chat__reply, .chat__turn-copy)")).toBeNull();
  });

  it("lists every readable Task in All Tasks and opens its Task card without changing the Group", async () => {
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
    const view = await openChat();
    await chooseWorkspace(view, "All Tasks");
    await waitFor(() => expect(taskRows(view)).toHaveLength(2));
    await waitFor(() => expect(element(view, ".all-tasks").textContent).toContain("First task"));
    expect(element(view, ".all-tasks").textContent).toContain("Second task");
    flush(() => fireEvent.click(element(view, '[data-task="t2"]')));
    await waitFor(() => expect(document.querySelector(".task-dialog")).toBeTruthy());
    const dialog = document.querySelector<HTMLElement>(".task-dialog")!;
    expect(dialog.dataset.task).toBe("t2");
    expect(dialog.dataset.sourceKind).toBe("group");
    expect(dialog.querySelector(".task-dialog__title")?.textContent).toBe("Second task");
    // Opening the card leaves the All Tasks view and active Chat alone.
    expect(element(view, ".all-tasks")).toBeTruthy();
    expect(view.container.querySelector(".chat__name--group")).toBeNull();

    // Only the card's explicit Group jump changes the active conversation.
    const more = document.querySelector<HTMLButtonElement>(".task-dialog__more");
    if (more === null) throw new Error("no More control on the Task card");
    flush(() => fireEvent.click(more));
    await waitFor(() =>
      expect(document.querySelector('[data-task-action="open-source"]')).toBeTruthy(),
    );
    flush(() =>
      fireEvent.click(
        document.querySelector<HTMLButtonElement>('[data-task-action="open-source"]')!,
      ),
    );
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
    await chooseWorkspace(view, "All Tasks");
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
      expect(element(view, ".all-tasks").textContent).toContain("No readable Tasks yet"),
    );
    const empty = element(view, ".board-lanes__empty");
    expect(empty.textContent).toContain(
      "Tasks you can read in your Groups and Boards appear here.",
    );
    expect(empty.querySelector("button")).toBeNull();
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
    const assigneeSelect = form.querySelector<HTMLSelectElement>('select[name="task_assignee"]')!;
    // A plain Group Task has no Board claimants, so editing it offers no Unassigned choice.
    expect([...assigneeSelect.options].map((option) => option.value)).not.toContain("");
  });

  it("keeps a same-named assignee apart on the Task card", async () => {
    // A second Bot called "Scout" leaves a plain "Scout" naming neither one.
    const twin: Bot = { ...space.otherBot, id: "b5", name: "Scout", chat: "h5" };
    const view = await openGroup({
      messages: [messageFixture("m1", "Twin work")],
      tasks: [taskFixture("t1", "m1", "ready", { assignee: "b5" })],
      extraBots: [twin],
    });
    await waitFor(() => expect(view.container.querySelector(".task-card")).toBeTruthy());

    const rows = [...view.container.querySelectorAll<HTMLElement>(".task-card__facts > div")];
    const assignee = rows.find((row) => row.querySelector("dt")?.textContent === "Assignee");
    const shown = assignee?.querySelector("dd")?.textContent?.trim();
    expect(shown).toContain("Scout");
    expect(shown).not.toBe("Scout");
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
});
