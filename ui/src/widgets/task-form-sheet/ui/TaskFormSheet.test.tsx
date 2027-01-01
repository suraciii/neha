// The one Task form assigns a Bot by ID. Two Bots named alike must still read
// apart before the write names one, or the User cannot choose which comes.
import { fireEvent, render, waitFor, within } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import type {
  Account,
  BoardView,
  Bot,
  Commands,
  Group,
  Message,
  TaskView,
  ThreadSummary,
} from "@/shared/api";
import { setLocale, t } from "@/shared/i18n";
import { botUsageOf } from "@/test/builders";
import TaskFormSheet from "./TaskFormSheet";

const account: Account = { id: "u1", display_name: "Ada", is_admin: false, role: "owner" };

const group: Group = {
  id: "g1",
  owner: "u1",
  name: "Design",
  created: "2026-01-01T00:00:00.000Z",
  members: [
    { member: { kind: "user", id: "u1" }, role: "manage" },
    { member: { kind: "bot", id: "bot-1" }, role: "post" },
    { member: { kind: "bot", id: "bot-2" }, role: "post" },
  ],
  status: "idle",
  active_runs: [],
} as Group;

function botOf(id: string, name: string): Bot {
  return {
    id,
    owner: "u1",
    name,
    computer: "p1",
    chat: `h-${id}`,
    created: "2026-01-01T00:00:00.000Z",
    access: { kind: "owner_only" },
    computer_access: {},
    manage_bots: false,
    full_access: false,
    grants: [],
    read_grants: [],
    thinking: null,
    model: null,
    response_mode: "mentions",
    usage: botUsageOf(),
    skills: [],
    mcps: [],
  };
}

function boardOf(id: string, name: string, overrides: Partial<BoardView> = {}): BoardView {
  return {
    board: id,
    owner: "u1",
    name,
    claimants: [],
    tags: [],
    created: "2026-01-01T00:00:00.000Z",
    standalone: true,
    members: [],
    archived: false,
    ...overrides,
  };
}

function taskOf(id: string, group: string, overrides: Partial<TaskView> = {}): TaskView {
  return {
    task: id,
    group,
    root_message: `m-${id}`,
    thread: `m-${id}`,
    owner: "u1",
    assignee: null,
    tags: [],
    needs: [],
    state: "ready",
    active_run: null,
    claimed_by: null,
    created: "2026-01-01T00:00:00.000Z",
    changed_seq: id,
    ...overrides,
  };
}

function threadOf(id: string, preview: string): ThreadSummary {
  return {
    thread: { id, chat: "board", preview },
    status: "idle",
  } as unknown as ThreadSummary;
}

interface Deferred<T> {
  promise: Promise<T>;
  resolve: (value: T) => void;
}

function deferred<T>(): Deferred<T> {
  let resolve: (value: T) => void = () => {};
  const promise = new Promise<T>((done) => {
    resolve = done;
  });
  return { promise, resolve };
}

describe("TaskFormSheet", () => {
  it("localizes a failure root Message when creating from a Chat and when promoting", () => {
    setLocale("zh-CN");
    try {
      const raw = "I could not answer: the Provider cut the reply at its output limit";
      const rootMessage = {
        id: "root-failure",
        chat: "g1",
        text: raw,
        author: { kind: "bot", id: "bot-1" },
        acting: null,
        file: null,
        at: "2026-01-01T00:00:00.000Z",
        seq: "1",
        run: "r1",
      } as unknown as Message;
      const create = render(() => (
        <TaskFormSheet
          mode="create"
          overview
          account={account}
          groups={[group]}
          rootMessage={rootMessage}
          tasks={[]}
          bots={[botOf("bot-1", "Scout")]}
          commands={{ command: vi.fn(async () => ({})) } as unknown as Commands}
          onClose={() => {}}
          onSaved={() => {}}
        />
      ));
      const text = document.querySelector<HTMLTextAreaElement>('textarea[name="task_text"]');
      const title = document.querySelector<HTMLInputElement>('input[name="task_title"]');
      if (!text || !title) throw new Error("missing create inputs");
      expect(text.value).toBe(t("chat.failure.truncated"));
      expect(title.value).toBe(t("chat.failure.truncated"));
      expect(document.body.textContent).not.toContain("Provider cut");
      create.unmount();

      const promote = render(() => (
        <TaskFormSheet
          mode="promote"
          group={group}
          account={account}
          rootMessage={rootMessage}
          tasks={[]}
          bots={[botOf("bot-1", "Scout")]}
          commands={{ command: vi.fn(async () => ({})) } as unknown as Commands}
          onClose={() => {}}
          onSaved={() => {}}
        />
      ));
      expect(within(document.body).getByText(t("chat.failure.truncated"))).toBeTruthy();
      expect(document.body.textContent).not.toContain("Provider cut");
      promote.unmount();
    } finally {
      setLocale("en-US");
    }
  });

  it("keeps typed Task text and short title when the account or locale changes", () => {
    const [currentAccount, setCurrentAccount] = createSignal(account);
    const view = render(() => (
      <TaskFormSheet
        mode="create"
        group={group}
        account={currentAccount()}
        tasks={[]}
        bots={[botOf("bot-1", "Scout")]}
        commands={{ command: vi.fn(async () => ({})) } as unknown as Commands}
        onClose={() => {}}
        onSaved={() => {}}
      />
    ));
    try {
      const text = document.querySelector<HTMLTextAreaElement>('textarea[name="task_text"]');
      const title = document.querySelector<HTMLInputElement>('input[name="task_title"]');
      if (!text || !title) throw new Error("missing create inputs");
      flush(() => fireEvent.input(text, { target: { value: "Draft task body" } }));
      flush(() => fireEvent.input(title, { target: { value: "Draft short title" } }));
      flush(() => setCurrentAccount({ ...account, role: "member", is_admin: false }));
      flush(() => setLocale("zh-CN"));
      expect(text.value).toBe("Draft task body");
      expect(title.value).toBe("Draft short title");
    } finally {
      flush(() => setLocale("en-US"));
      view.unmount();
    }
  });

  it("assigns the Bot whose ID the User chose, not one sharing its name", async () => {
    const command = vi.fn(async () => ({ task: "t1", message: "m1" }));
    const onSaved = vi.fn();
    render(() => (
      <TaskFormSheet
        mode="create"
        group={group}
        account={account}
        tasks={[]}
        bots={[botOf("bot-1", "Scout"), botOf("bot-2", "Scout")]}
        commands={{ command } as unknown as Commands}
        onClose={() => {}}
        onSaved={onSaved}
      />
    ));

    const assignee = document.querySelector<HTMLSelectElement>('select[name="task_assignee"]');
    if (!assignee) throw new Error("no assignee picker");
    const labels = [...assignee.options]
      .filter((option) => option.value !== "")
      .map((option) => option.textContent?.trim() ?? "");
    expect(labels).toHaveLength(2);
    expect(labels.every((label) => label.includes("Scout"))).toBe(true);
    // Two options reading "Scout" would leave the choice to record order.
    expect(new Set(labels).size).toBe(2);

    const text = document.querySelector<HTMLTextAreaElement>('textarea[name="task_text"]');
    if (!text) throw new Error("no Task name field");
    flush(() => fireEvent.input(text, { target: { value: "Plan launch" } }));
    flush(() => fireEvent.change(assignee, { target: { value: "bot-2" } }));
    const form = document.querySelector("form");
    if (!form) throw new Error("no Task form");
    fireEvent.submit(form);

    await waitFor(() =>
      expect(command).toHaveBeenCalledWith(
        "task_create",
        expect.objectContaining({ assignee: "bot-2" }),
      ),
    );
    expect(onSaved).toHaveBeenCalled();
  });

  it("offers no Unassigned choice in a Group and asks for a Bot before it writes", async () => {
    const command = vi.fn(async () => ({ task: "t1", message: "m1" }));
    render(() => (
      <TaskFormSheet
        mode="create"
        group={group}
        account={account}
        tasks={[]}
        bots={[botOf("bot-1", "Scout")]}
        commands={{ command } as unknown as Commands}
        onClose={() => {}}
        onSaved={() => {}}
      />
    ));

    const assignee = document.querySelector<HTMLSelectElement>('select[name="task_assignee"]');
    if (!assignee) throw new Error("no assignee picker");
    // A Group Task left unassigned would never run: no Board claims it.
    const choices = [...assignee.options].filter((option) => !option.disabled);
    expect(choices.map((option) => option.value)).toEqual(["bot-1"]);

    const text = document.querySelector<HTMLTextAreaElement>('textarea[name="task_text"]');
    if (!text) throw new Error("no Task name field");
    flush(() => fireEvent.input(text, { target: { value: "Plan launch" } }));
    const form = document.querySelector("form");
    if (!form) throw new Error("no Task form");
    fireEvent.submit(form);

    await waitFor(() =>
      expect(document.querySelector('[role="alert"]')?.textContent).toBe(
        "Choose the Bot that works on this Task.",
      ),
    );
    expect(command).not.toHaveBeenCalled();
  });

  it("refuses clearing a plain Group Task assignee while keeping Unassigned on a Board", async () => {
    const plainTask = taskOf("t1", group.id, { assignee: "bot-1" });
    const groupCommand = vi.fn(async () => ({ task: "t1" }));
    const groupView = render(() => (
      <TaskFormSheet
        mode="edit"
        group={group}
        account={account}
        task={plainTask}
        tasks={[plainTask]}
        titles={{ "m-t1": "Group work" }}
        bots={[botOf("bot-1", "Scout")]}
        commands={{ command: groupCommand } as unknown as Commands}
        onClose={() => {}}
        onSaved={() => {}}
      />
    ));

    const groupSelect = document.querySelector<HTMLSelectElement>('select[name="task_assignee"]');
    if (!groupSelect) throw new Error("no assignee picker");
    expect([...groupSelect.options].map((option) => option.value)).toEqual(["bot-1"]);
    groupView.unmount();

    const targetBoard = boardOf("b1", "Roadmap", {
      members: [
        { member: { kind: "user", id: account.id }, role: "manage" },
        { member: { kind: "bot", id: "bot-1" }, role: "post" },
      ],
    });
    const boardTask = taskOf("t2", targetBoard.board, { assignee: "bot-1" });
    const boardCommand = vi.fn(async () => ({ task: "t2" }));
    render(() => (
      <TaskFormSheet
        mode="edit"
        group={targetBoard}
        account={account}
        task={boardTask}
        tasks={[boardTask]}
        titles={{ "m-t2": "Board work" }}
        bots={[botOf("bot-1", "Scout")]}
        commands={{ command: boardCommand } as unknown as Commands}
        onClose={() => {}}
        onSaved={() => {}}
      />
    ));

    const boardSelect = document.querySelector<HTMLSelectElement>('select[name="task_assignee"]');
    if (!boardSelect) throw new Error("no Board assignee picker");
    expect([...boardSelect.options].map((option) => option.value)).toEqual(["", "bot-1"]);
    flush(() => fireEvent.change(boardSelect, { target: { value: "" } }));
    const form = document.querySelector("form");
    if (!form) throw new Error("no Task form");
    fireEvent.submit(form);
    await waitFor(() =>
      expect(boardCommand).toHaveBeenCalledWith("task_update", {
        task: "t2",
        clear_assignee: true,
      }),
    );
  });

  it("offers the standard quiet Button when promotion has no writable Board", () => {
    const onClose = vi.fn();
    const onCreateBoard = vi.fn();
    render(() => (
      <TaskFormSheet
        mode="promote"
        group={group}
        boards={[]}
        onCreateBoard={onCreateBoard}
        onClose={onClose}
        tasks={[]}
        bots={[]}
        commands={{ command: vi.fn() } as unknown as Commands}
        onSaved={() => {}}
      />
    ));

    const action = [...document.querySelectorAll<HTMLButtonElement>("button")].find(
      (candidate) => candidate.textContent?.trim() === "New Board",
    );
    if (!action) throw new Error("no New Board button");
    // The old `btn--secondary` was never defined; the shared Button supplies
    // the quiet variant instead.
    expect(action.classList.contains("btn")).toBe(true);
    expect(action.classList.contains("btn--quiet")).toBe(true);
    expect(action.getAttribute("type")).toBe("button");
    fireEvent.click(action);
    // The form stays mounted while the Board form covers it, so the draft
    // survives and the reader returns here.
    expect(onClose).not.toHaveBeenCalled();
    expect(onCreateBoard).toHaveBeenCalledTimes(1);
  });

  it("returns to promotion on the Board it just created and keeps its root context", () => {
    const [boards, setBoards] = createSignal<BoardView[]>([]);
    const onClose = vi.fn();
    let finish: ((created: string | null) => void) | undefined;
    const onCreateBoard = vi.fn((onFinished: (created: string | null) => void) => {
      finish = onFinished;
    });
    render(() => (
      <TaskFormSheet
        mode="promote"
        group={group}
        boards={boards()}
        onCreateBoard={onCreateBoard}
        rootMessage={{ id: "m1", text: "Ship the launch", chat: "g1" } as Message}
        onClose={onClose}
        tasks={[]}
        bots={[botOf("bot-1", "Scout")]}
        commands={{ command: vi.fn(async () => []) } as unknown as Commands}
        onSaved={() => {}}
      />
    ));

    const action = [...document.querySelectorAll<HTMLButtonElement>("button")].find(
      (candidate) => candidate.textContent?.trim() === "New Board",
    );
    if (!action) throw new Error("no New Board button");
    flush(() => fireEvent.click(action));
    expect(document.querySelector(".task-form")).toBeNull();

    flush(() => setBoards([boardOf("board-new", "Launch Board")]));
    flush(() => finish?.("board-new"));
    const select = document.querySelector<HTMLSelectElement>('select[name="task_board"]');
    if (!select) throw new Error("no Board picker after creating the Board");
    expect(select.value).toBe("board-new");
    expect([...select.options].map((option) => option.textContent?.trim())).toEqual([
      "Launch Board",
    ]);
    // The promoted root never leaves the form while the Board is created.
    expect(document.querySelector(".task-form__root")?.textContent).toBe("Ship the launch");
    expect(onClose).not.toHaveBeenCalled();
  });
});

describe("TaskFormSheet overview create", () => {
  const writableBoard = (id: string, name: string, extra: Partial<BoardView> = {}) =>
    boardOf(id, name, {
      members: [
        { member: { kind: "bot", id: "bot-1" }, role: "post" },
        { member: { kind: "bot", id: "bot-2" }, role: "post" },
      ],
      ...extra,
    });

  it("starts with no Board, switches Board cleanly, ignores stale reads, and creates on the chosen Board", async () => {
    const boardA = writableBoard("board-a", "Board A", { tags: ["alpha"] });
    const boardB = writableBoard("board-b", "Board B", { tags: ["beta"] });
    const archived = writableBoard("board-archived", "Old Board", { archived: true });
    const readOnly = boardOf("board-read", "Read Board", {
      owner: "u2",
      members: [{ member: { kind: "user", id: "u1" }, role: "read" }],
    });
    const legacy = boardOf("board-legacy", "Legacy Board", { standalone: false });
    const tasksA = deferred<TaskView[]>();
    const threadsA = deferred<ThreadSummary[]>();
    const tasksB = deferred<TaskView[]>();
    const threadsB = deferred<ThreadSummary[]>();
    const tasksA2 = deferred<TaskView[]>();
    const threadsA2 = deferred<ThreadSummary[]>();
    let listCalls = 0;
    let threadCalls = 0;
    const command = vi.fn(async (name: string, args: Record<string, unknown>) => {
      if (name === "task_list") {
        listCalls += 1;
        if (args.board === "board-a") return listCalls === 1 ? tasksA.promise : tasksA2.promise;
        if (args.board === "board-b") return tasksB.promise;
      }
      if (name === "group_threads_list") {
        threadCalls += 1;
        if (args.group === "board-a") {
          return threadCalls === 1 ? threadsA.promise : threadsA2.promise;
        }
        if (args.group === "board-b") return threadsB.promise;
      }
      if (name === "task_create") return { task: "created-1", message: "message-1" };
      throw new Error(`unexpected ${name}`);
    });
    const onSaved = vi.fn();
    const onClose = vi.fn();
    render(() => (
      <TaskFormSheet
        mode="create"
        overview
        account={account}
        boards={[boardA, boardB, archived, readOnly, legacy]}
        tasks={[]}
        bots={[botOf("bot-1", "Scout"), botOf("bot-2", "Quill")]}
        commands={{ command } as unknown as Commands}
        onClose={onClose}
        onSaved={onSaved}
      />
    ));

    const boardSelect = document.querySelector<HTMLSelectElement>('select[name="task_board"]');
    if (!boardSelect) throw new Error("no Board picker");
    expect(boardSelect.value).toBe("");
    expect([...boardSelect.options].map((option) => option.textContent?.trim())).toEqual([
      "Choose a Board",
      "Board A",
      "Board B",
    ]);
    const submit = document.querySelector<HTMLButtonElement>('.dialog__foot button[type="submit"]');
    if (!submit) throw new Error("no Create Task action");
    expect(submit.disabled).toBe(true);

    const text = document.querySelector<HTMLTextAreaElement>('textarea[name="task_text"]');
    const tags = document.querySelector<HTMLInputElement>('input[name="task_tags"]');
    const assignee = document.querySelector<HTMLSelectElement>('select[name="task_assignee"]');
    if (!text || !tags || !assignee) throw new Error("missing Task form fields");
    flush(() => fireEvent.input(text, { target: { value: "Write the launch note" } }));
    flush(() => fireEvent.input(tags, { target: { value: "alpha, shared" } }));

    // Choosing Board A loads its assignable Bots and prerequisites.
    flush(() => fireEvent.change(boardSelect, { target: { value: "board-a" } }));
    tasksA.resolve([taskOf("ta1", "board-a")]);
    threadsA.resolve([threadOf("m-ta1", "Plan A task")]);
    await waitFor(() =>
      expect(document.querySelector(".task-form__needs")?.textContent).toContain("Plan A task"),
    );
    expect(command).toHaveBeenCalledWith("group_threads_list", {
      group: "board-a",
      threads: ["m-ta1"],
    });
    expect(
      [...document.querySelectorAll<HTMLOptionElement>("#task-form-tags option")].map(
        (option) => option.value,
      ),
    ).toContain("alpha");
    flush(() => fireEvent.change(assignee, { target: { value: "bot-1" } }));
    const needA = document.querySelector<HTMLInputElement>(
      '.task-form__needs input[type="checkbox"]',
    );
    if (!needA) throw new Error("no prerequisite on Board A");
    flush(() => fireEvent.click(needA));
    expect(needA.checked).toBe(true);

    // Switching to Board B clears the Bot and prerequisite but keeps the text and tags.
    flush(() => fireEvent.change(boardSelect, { target: { value: "board-b" } }));
    await waitFor(() => expect(assignee.value).toBe(""));
    expect(text.value).toBe("Write the launch note");
    expect(tags.value).toBe("alpha, shared");
    expect(document.querySelector(".task-form__needs")).toBeNull();
    // The tag candidates follow the newly chosen Board as well.
    const betaOptions = [
      ...document.querySelectorAll<HTMLOptionElement>("#task-form-tags option"),
    ].map((option) => option.value);
    expect(betaOptions).toContain("beta");
    expect(betaOptions).not.toContain("alpha");

    // Switching straight to Board A again starts a new read; the late Board B
    // answer is from the previous target and must not land.
    flush(() => fireEvent.change(boardSelect, { target: { value: "board-a" } }));
    tasksB.resolve([taskOf("tb1", "board-b")]);
    threadsB.resolve([threadOf("m-tb1", "Plan B stale")]);
    await Promise.resolve();
    await Promise.resolve();
    await Promise.resolve();
    expect(document.querySelector(".task-form")?.textContent).not.toContain("Plan B stale");

    tasksA2.resolve([taskOf("ta2", "board-a")]);
    threadsA2.resolve([threadOf("m-ta2", "Plan A fresh")]);
    await waitFor(() =>
      expect(document.querySelector(".task-form__needs")?.textContent).toContain("Plan A fresh"),
    );
    const needA2 = document.querySelector<HTMLInputElement>(
      '.task-form__needs input[type="checkbox"]',
    );
    if (!needA2) throw new Error("no refreshed prerequisite on Board A");
    expect(needA2.checked).toBe(false);
    flush(() => fireEvent.click(needA2));
    flush(() => fireEvent.change(assignee, { target: { value: "bot-2" } }));
    const form = document.querySelector("form");
    if (!form) throw new Error("no Task form");
    flush(() => fireEvent.submit(form));
    await waitFor(() => expect(onSaved).toHaveBeenCalledTimes(1));

    expect(command).toHaveBeenCalledWith("task_create", {
      group: "board-a",
      text: "Write the launch note",
      assignee: "bot-2",
      tags: ["alpha", "shared"],
      needs: ["ta2"],
    });
    expect(onSaved).toHaveBeenCalledWith({
      task: "created-1",
      message: "message-1",
      board: "board-a",
    });
  });

  it("offers no submittable target when no active standalone Board is writable", async () => {
    const command = vi.fn();
    const boards = [
      boardOf("board-archived", "Old Board", { archived: true }),
      boardOf("board-read", "Read Board", {
        owner: "u2",
        members: [{ member: { kind: "user", id: "u1" }, role: "read" }],
      }),
      boardOf("board-legacy", "Legacy Board", { standalone: false }),
    ];
    render(() => (
      <TaskFormSheet
        mode="create"
        overview
        account={account}
        boards={boards}
        tasks={[]}
        bots={[]}
        commands={{ command } as unknown as Commands}
        onClose={() => {}}
        onSaved={() => {}}
      />
    ));
    expect(document.querySelector(".task-form__empty")?.textContent).toContain(
      "No active Board you can post to yet.",
    );
    const submit = document.querySelector<HTMLButtonElement>('.dialog__foot button[type="submit"]');
    if (!submit) throw new Error("no Create Task action");
    expect(submit.disabled).toBe(true);
    const form = document.querySelector("form");
    if (!form) throw new Error("no Task form");
    fireEvent.submit(form);
    await Promise.resolve();
    expect(command).not.toHaveBeenCalled();
  });

  it("clears an overview target when the Board loses write access", async () => {
    const writable = writableBoard("board-a", "Board A");
    const [boards, setBoards] = createSignal<BoardView[]>([writable]);
    const command = vi.fn(async (name: string) => {
      if (name === "task_list" || name === "group_threads_list") return [];
      throw new Error(`unexpected ${name}`);
    });
    render(() => (
      <TaskFormSheet
        mode="create"
        overview
        account={account}
        boards={boards()}
        tasks={[]}
        bots={[botOf("bot-1", "Scout")]}
        commands={{ command } as unknown as Commands}
        onClose={() => {}}
        onSaved={() => {}}
      />
    ));
    const select = document.querySelector<HTMLSelectElement>('select[name="task_board"]');
    if (!select) throw new Error("no Board picker");
    flush(() => fireEvent.change(select, { target: { value: "board-a" } }));
    await waitFor(() => expect(select.value).toBe("board-a"));
    // The Board turns read-only while the form is open: the target clears and
    // the form stops offering a submittable choice.
    const readOnly = boardOf("board-a", "Board A", {
      owner: "u2",
      members: [{ member: { kind: "user", id: "u1" }, role: "read" }],
    });
    flush(() => setBoards([readOnly]));
    await waitFor(() =>
      expect(document.querySelector(".task-form__empty")?.textContent).toContain(
        "No active Board you can post to yet.",
      ),
    );
    const submit = document.querySelector<HTMLButtonElement>('.dialog__foot button[type="submit"]');
    expect(submit?.disabled).toBe(true);
  });

  it("keeps a single-Board create locked to its Board and promotes to the first writable Board", async () => {
    const board = boardOf("board-1", "Locked Board", {
      members: [{ member: { kind: "bot", id: "bot-1" }, role: "post" }],
    });
    const other = boardOf("board-2", "Another Board");
    const command = vi.fn(async (name: string) => {
      if (name === "task_create") return { task: "t-single", message: "m-single" };
      if (name === "task_promote") return { task: "t-promoted", message: "m-promoted" };
      if (name === "task_list" || name === "group_threads_list") return [];
      throw new Error(`unexpected ${name}`);
    });
    const onSaved = vi.fn();
    const first = render(() => (
      <TaskFormSheet
        mode="create"
        group={board}
        account={account}
        boards={[other]}
        tasks={[]}
        bots={[botOf("bot-1", "Scout")]}
        commands={{ command } as unknown as Commands}
        onClose={() => {}}
        onSaved={onSaved}
      />
    ));
    expect(document.querySelector('select[name="task_board"]')).toBeNull();
    const text = document.querySelector<HTMLTextAreaElement>('textarea[name="task_text"]');
    if (!text) throw new Error("no Task name field");
    flush(() => fireEvent.input(text, { target: { value: "Locked task" } }));
    const form = document.querySelector("form");
    if (!form) throw new Error("no Task form");
    flush(() => fireEvent.submit(form));
    await waitFor(() =>
      expect(command).toHaveBeenCalledWith(
        "task_create",
        expect.objectContaining({ group: "board-1", text: "Locked task" }),
      ),
    );
    expect(onSaved).toHaveBeenCalledWith({ task: "t-single", message: "m-single" });
    first.unmount();

    command.mockClear();
    const onPromoted = vi.fn();
    const readOnly = boardOf("board-read", "Read Board", {
      owner: "u2",
      members: [{ member: { kind: "user", id: "u1" }, role: "read" }],
    });
    const rootMessage = {
      id: "root-1",
      chat: "g1",
      text: "Promote this discussion",
      author: { kind: "user", id: "u1" },
      acting: null,
      file: null,
      at: "2026-01-01T00:00:00.000Z",
      seq: "1",
      run: null,
      runs: [],
      mentions: [],
      all_bots: false,
      thread_id: "root-1",
    } as unknown as Message;
    render(() => (
      <TaskFormSheet
        mode="promote"
        group={group}
        account={account}
        boards={[readOnly, other, board]}
        rootMessage={rootMessage}
        tasks={[]}
        bots={[]}
        commands={{ command } as unknown as Commands}
        onClose={() => {}}
        onSaved={onPromoted}
      />
    ));
    const promoteBoard = document.querySelector<HTMLSelectElement>('select[name="task_board"]');
    if (!promoteBoard) throw new Error("no promote Board picker");
    expect(promoteBoard.value).toBe("board-2");
    expect([...promoteBoard.options].map((option) => option.value)).toEqual(["board-2", "board-1"]);
    const promoteForm = document.querySelector("form");
    if (!promoteForm) throw new Error("no promote form");
    flush(() => fireEvent.submit(promoteForm));
    await waitFor(() =>
      expect(command).toHaveBeenCalledWith(
        "task_promote",
        expect.objectContaining({ message: "root-1", board: "board-2" }),
      ),
    );
    expect(onPromoted).toHaveBeenCalledWith({
      task: "t-promoted",
      message: "m-promoted",
      board: "board-2",
    });
  });

  it("allows clearing assignee and title on plain Group Draft edits and places start_run below Assignee", async () => {
    const draftTask = taskOf("t-draft", group.id, {
      state: "draft",
      assignee: "bot-1",
      title: "Old title",
    });
    const editCommand = vi.fn(async () => ({ task: "t-draft" }));
    const onSaved = vi.fn();
    const editView = render(() => (
      <TaskFormSheet
        mode="edit"
        group={group}
        account={account}
        task={draftTask}
        tasks={[draftTask]}
        titles={{ "m-t-draft": "Body text" }}
        bots={[botOf("bot-1", "Scout")]}
        commands={{ command: editCommand } as unknown as Commands}
        onClose={() => {}}
        onSaved={onSaved}
      />
    ));

    const assigneeSelect = document.querySelector<HTMLSelectElement>(
      'select[name="task_assignee"]',
    );
    const titleInput = document.querySelector<HTMLInputElement>('input[name="task_title"]');
    if (!assigneeSelect || !titleInput) throw new Error("missing edit inputs");
    expect([...assigneeSelect.options].map((option) => option.value)).toEqual(["", "bot-1"]);
    flush(() => fireEvent.change(assigneeSelect, { target: { value: "" } }));
    flush(() => fireEvent.input(titleInput, { target: { value: "" } }));
    const editForm = document.querySelector("form");
    if (!editForm) throw new Error("no edit form");
    fireEvent.submit(editForm);
    await waitFor(() =>
      expect(editCommand).toHaveBeenCalledWith("task_update", {
        task: "t-draft",
        clear_title: true,
        clear_assignee: true,
      }),
    );
    expect(onSaved).toHaveBeenCalledTimes(1);
    editView.unmount();

    const createCommand = vi.fn(async () => ({ task: "t-new", message: "m-new" }));
    render(() => (
      <TaskFormSheet
        mode="create"
        group={group}
        account={account}
        defaultState="draft"
        tasks={[]}
        bots={[botOf("bot-1", "Scout")]}
        commands={{ command: createCommand } as unknown as Commands}
        onClose={() => {}}
        onSaved={() => {}}
      />
    ));

    const createAssignee = document.querySelector<HTMLSelectElement>(
      'select[name="task_assignee"]',
    );
    if (!createAssignee) throw new Error("no create assignee picker");
    expect(document.querySelector('input[type="checkbox"]')).toBeNull();
    flush(() => fireEvent.change(createAssignee, { target: { value: "bot-1" } }));
    const startRunCheckbox = await waitFor(() => {
      const box = document.querySelector<HTMLInputElement>('input[type="checkbox"]');
      if (!box) throw new Error("start_run checkbox did not appear");
      return box;
    });
    expect(
      Boolean(
        createAssignee.compareDocumentPosition(startRunCheckbox) & Node.DOCUMENT_POSITION_FOLLOWING,
      ),
    ).toBe(true);
    flush(() => fireEvent.click(startRunCheckbox));
    const text = document.querySelector<HTMLTextAreaElement>('textarea[name="task_text"]');
    const shortTitle = document.querySelector<HTMLInputElement>('input[name="task_title"]');
    if (!text || !shortTitle) throw new Error("missing create inputs");
    flush(() => fireEvent.input(text, { target: { value: "Design the flow" } }));
    flush(() => fireEvent.input(shortTitle, { target: { value: "Flow spec" } }));
    const createForm = document.querySelector("form");
    if (!createForm) throw new Error("no create form");
    fireEvent.submit(createForm);
    await waitFor(() =>
      expect(createCommand).toHaveBeenCalledWith("task_create", {
        group: group.id,
        text: "Design the flow",
        title: "Flow spec",
        state: "draft",
        start_run: true,
        assignee: "bot-1",
        tags: [],
        needs: [],
      }),
    );
  });

  it("strips leading @mention into shortTitle and forwards file_ids and source_chat from 1:1 messages", async () => {
    const group: Group = {
      id: "g-design",
      owner: "u1",
      name: "Design",
      created: "2026-01-01T00:00:00Z",
      members: [
        { member: { kind: "user", id: "u1" }, role: "manage" },
        { member: { kind: "bot", id: "bot-1" }, role: "post", subscription: "mentions" },
      ],
      status: "idle",
      active_runs: [],
      deleted_bots: [],
    };
    const rootWithImage: Message = {
      id: "dm-img",
      chat: "c-dm",
      author: { kind: "user", id: "u1" },
      acting: null,
      text: "@Scout Polish the mobile header",
      at: "2026-01-01T00:00:00Z",
      seq: "5",
      run: null,
      file: "f-shot-1",
      files: ["f-shot-1", "f-shot-2"],
    };
    const command = vi.fn(async (name: string) => {
      if (name === "task_list" || name === "group_threads_list") return [];
      if (name === "task_create") return { task: "t-img", message: "m-img", state: "draft" };
      throw new Error(`unexpected ${name}`);
    });
    render(() => (
      <TaskFormSheet
        mode="create"
        overview
        defaultState="draft"
        account={account}
        groups={[group]}
        boards={[]}
        sourceChat="c-dm"
        rootMessage={rootWithImage}
        tasks={[]}
        bots={[botOf("bot-1", "Scout")]}
        commands={{ command } as unknown as Commands}
        onClose={() => {}}
        onSaved={() => {}}
      />
    ));
    const titleInput = document.querySelector<HTMLInputElement>('input[name="task_title"]');
    expect(titleInput?.value).toBe("Polish the mobile header");
    const targetSelect = document.querySelector<HTMLSelectElement>('select[name="task_board"]');
    if (!targetSelect) throw new Error("missing target select");
    flush(() => fireEvent.change(targetSelect, { target: { value: group.id } }));
    const form = document.querySelector("form");
    if (!form) throw new Error("missing form");
    fireEvent.submit(form);
    await waitFor(() =>
      expect(command).toHaveBeenCalledWith("task_create", {
        group: group.id,
        text: "@Scout Polish the mobile header",
        title: "Polish the mobile header",
        state: "draft",
        assignee: null,
        tags: [],
        needs: [],
        file_ids: ["f-shot-1", "f-shot-2"],
        source_chat: "c-dm",
      }),
    );
  });
});
