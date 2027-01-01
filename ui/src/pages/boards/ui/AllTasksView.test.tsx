import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type {
  Account,
  AttentionEntry,
  BoardView,
  Bot,
  Commands,
  Group,
  TaskView,
  ThreadSummary,
  User,
} from "@/shared/api";
import { messageFor } from "@/shared/lib/errors";
import { botUsageOf } from "@/test/builders";
import AllTasksView from "./AllTasksView";

const account: Account = { id: "u1", display_name: "Ada", is_admin: false, role: "member" };

function board(id: string, name: string, overrides: Partial<BoardView> = {}): BoardView {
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

const launch = board("launch", "Launch Board", {
  members: [{ member: { kind: "bot", id: "bot-1" }, role: "post" }],
});
const quiet = board("quiet", "Quiet Board", {
  owner: "u2",
  members: [{ member: { kind: "user", id: "u1" }, role: "read" }],
});
const legacy = board("legacy", "Legacy Board", { standalone: false });
const oldBoard = board("old", "Old Board", { archived: true });

const designGroup: Group = {
  id: "g1",
  owner: "u1",
  name: "Design Group",
  created: "2026-01-01T00:00:00.000Z",
  members: [{ member: { kind: "user", id: "u1" }, role: "manage" }],
  status: "idle",
  active_runs: [],
} as Group;

function task(id: string, groupId: string, overrides: Partial<TaskView> = {}): TaskView {
  return {
    task: id,
    group: groupId,
    root_message: `m-${id}`,
    thread: `m-${id}`,
    owner: "u1",
    assignee: null,
    tags: [],
    needs: [],
    state: "blocked",
    active_run: null,
    claimed_by: null,
    created: "2026-01-01T00:00:00.000Z",
    changed_seq: id,
    ...overrides,
  };
}

function threadSummary(id: string, preview: string): ThreadSummary {
  return { thread: { id, chat: "x", preview }, status: "idle" } as unknown as ThreadSummary;
}

function bot(id: string, name: string): Bot {
  return {
    id,
    owner: "u1",
    name,
    computer: "c1",
    chat: `chat-${id}`,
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
  } as unknown as Bot;
}

function question(id: string, container: string, message: string, text: string): AttentionEntry {
  return {
    kind: "question",
    question: {
      question: id,
      message,
      run: `run-${id}`,
      chat: container,
      bot: "b1",
      acting: "u1",
      step: 1,
      index: 0,
      call: "call",
      input: { text, options: ["A", "B"] },
      decision: null,
      answer: null,
      expired: false,
      closed: false,
      expires_at: null,
      seq: "1",
    },
    conversation: null,
    conversationId: container,
    bot: "b1",
    botName: "Scout",
    detail: "",
    waitingOn: "u1",
  } as unknown as AttentionEntry;
}

function approval(id: string, container: string, run: string, detail: string): AttentionEntry {
  return {
    kind: "approval",
    approval: {
      approval: id,
      run,
      bot: "b1",
      chat: container,
      tool: "write_file",
      summary: detail,
      reason: "file_write",
      action: "write",
      step: 1,
    },
    conversation: null,
    conversationId: container,
    bot: "b1",
    botName: "Scout",
    detail,
    waitingOn: "u1",
  } as unknown as AttentionEntry;
}

function credential(id: string, container: string, run: string, detail: string): AttentionEntry {
  return {
    kind: "credential",
    request: {
      request: id,
      run,
      chat: container,
      bot: "b1",
      kind: "login",
      name: "example",
      label: detail,
      purpose: "",
      saved: false,
      declined: false,
    },
    conversation: null,
    conversationId: container,
    bot: "b1",
    botName: "Scout",
    detail,
    waitingOn: "u1",
  } as unknown as AttentionEntry;
}

function takeover(id: string, container: string, run: string, detail: string): AttentionEntry {
  return {
    kind: "control_request",
    run,
    wait: { reason: "control_request", request: id },
    conversation: null,
    conversationId: container,
    bot: "b1",
    botName: "Scout",
    detail,
    waitingOn: "u1",
  } as unknown as AttentionEntry;
}

function deferred<T>() {
  let resolve: (value: T) => void = () => {};
  const promise = new Promise<T>((done) => {
    resolve = done;
  });
  return { promise, resolve };
}

const baseProps = {
  account,
  boards: [launch, quiet, legacy],
  archivedBoards: [oldBoard],
  groups: [designGroup],
  users: [] as User[],
  bots: [] as Bot[],
  onOpenBoard: () => {},
};

afterEach(() => {
  cleanup();
  document.body.replaceChildren();
  vi.restoreAllMocks();
});

describe("AllTasksView", () => {
  it("reads only the Threads each container's Tasks reference", async () => {
    const command = vi.fn(async (name: string, args: Record<string, unknown>) => {
      if (name === "task_list") {
        return [task("t1", "launch"), task("t2", "launch"), task("t3", "g1")];
      }
      if (name === "group_threads_list") {
        if (args.group === "launch") return [threadSummary("m-t1", "Prep launch")];
        if (args.group === "g1") return [threadSummary("m-t3", "Design review")];
        throw new Error(`no such container ${String(args.group)}`);
      }
      throw new Error(`unexpected ${name}`);
    });
    const view = render(() => (
      <AllTasksView
        {...baseProps}
        commands={{ command } as unknown as Commands}
        attention={() => []}
        events={() => 0}
        openings={() => 0}
        onOpenTask={() => {}}
      />
    ));
    await waitFor(() => expect(view.container.querySelector('[data-task="t1"]')).toBeTruthy());
    expect(command).toHaveBeenCalledWith("group_threads_list", {
      group: "launch",
      threads: ["m-t1", "m-t2"],
    });
    expect(command).toHaveBeenCalledWith("group_threads_list", {
      group: "g1",
      threads: ["m-t3"],
    });
  });

  it("lists Tasks from Boards and Groups with their source, title, filter, and Task card hand-off", async () => {
    const rows = [
      task("t1", "launch", { tags: ["design"] }),
      task("t2", "g1", { tags: ["review"] }),
      task("t3", "gone", { state: "ready", tags: [] }),
      task("t4", "old", { state: "completed", tags: ["archive"] }),
    ];
    const order: string[] = [];
    const command = vi.fn(async (name: string, args: Record<string, unknown>) => {
      if (name === "task_list") {
        order.push("task_list");
        expect(args).toEqual({ limit: 500 });
        return rows;
      }
      if (name === "group_threads_list") {
        if (args.group === "launch") return [threadSummary("m-t1", "Prep launch")];
        if (args.group === "g1") return [threadSummary("m-t2", "Design review")];
        if (args.group === "old") return [threadSummary("m-t4", "Old work")];
        throw new Error("no such container");
      }
      throw new Error(`unexpected ${name}`);
    });
    const onOpenTask = vi.fn();
    const onOpenBoard = vi.fn();
    const onBack = vi.fn();
    const view = render(() => (
      <AllTasksView
        {...baseProps}
        commands={{ command } as unknown as Commands}
        attention={() => []}
        events={() => 0}
        openings={() => 0}
        onOpenTask={onOpenTask}
        onOpenBoard={onOpenBoard}
        onBack={onBack}
      />
    ));
    await waitFor(() =>
      expect(view.container.querySelectorAll(".board-lanes__card")).toHaveLength(4),
    );
    await waitFor(() =>
      expect(view.container.querySelector('[data-task="t1"]')?.textContent).toContain(
        "Prep launch",
      ),
    );
    // The workspace view keeps its own Back step for the phone's one-surface
    // layout, matching the Boards index.
    const back = view.container.querySelector<HTMLButtonElement>(".all-tasks .page__back");
    if (!back) throw new Error("no All Tasks Back control");
    expect(back.classList.contains("board-head__back")).toBe(true);
    flush(() => fireEvent.click(back));
    expect(onBack).toHaveBeenCalledTimes(1);

    // Each card names its source: Board kanban, Group users, archived Board,
    // and no source for a container this page cannot resolve.
    expect(
      view.container.querySelector('[data-task="t1"] .board-lanes__source')?.textContent,
    ).toContain("Launch Board");
    expect(
      view.container.querySelector('[data-task="t2"] .board-lanes__source')?.textContent,
    ).toContain("Design Group");
    expect(
      view.container
        .querySelector('[data-task="t2"] .board-lanes__source use')
        ?.getAttribute("href"),
    ).toContain("i-users");
    expect(
      view.container.querySelector('[data-task="t4"] .board-lanes__source')?.textContent,
    ).toContain("Old Board");
    const unknown = view.container.querySelector('[data-task="t3"]');
    expect(unknown?.textContent).toContain("Untitled Task");
    expect(unknown?.querySelector(".board-lanes__source")).toBeNull();
    expect(unknown?.querySelector(".board-lanes__labels")).toBeNull();
    expect(unknown?.textContent).not.toContain("gone");
    // Overview cards show source instead of labels.
    expect(view.container.querySelector('[data-task="t1"] .board-lanes__labels')).toBeNull();

    // The scope menu switches to another readable Board without changing the
    // list on its own.
    const trigger = view.container.querySelector<HTMLButtonElement>("[data-board-scope-trigger]");
    if (!trigger) throw new Error("no scope trigger");
    expect(trigger.textContent).toContain("All Tasks");
    flush(() => fireEvent.click(trigger));
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeTruthy());
    expect(
      [...document.querySelectorAll<HTMLButtonElement>("[data-board-scope-item]")].map(
        (item) => item.dataset.boardScopeItem,
      ),
    ).toEqual(["all", "board:launch", "board:quiet"]);
    flush(() =>
      fireEvent.click(
        document.querySelector<HTMLButtonElement>('[data-board-scope-item="board:launch"]')!,
      ),
    );
    expect(onOpenBoard).toHaveBeenCalledWith("launch");
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeNull());
    expect(onOpenTask).not.toHaveBeenCalled();

    // Filter narrows by label; the active filter count is visible on the entry.
    flush(() =>
      fireEvent.click(view.container.querySelector<HTMLButtonElement>("[data-all-filter]")!),
    );
    await waitFor(() =>
      expect(view.container.querySelector(".board-lanes__filter-panel")).toBeTruthy(),
    );
    const designTag = [...view.container.querySelectorAll<HTMLButtonElement>(".chip")].find(
      (chip) => chip.textContent?.trim() === "design",
    );
    if (!designTag) throw new Error("no design filter chip");
    flush(() => fireEvent.click(designTag));
    await waitFor(() =>
      expect(view.container.querySelectorAll(".board-lanes__card")).toHaveLength(1),
    );
    const filter = view.container.querySelector<HTMLButtonElement>("[data-all-filter]");
    expect(filter?.getAttribute("aria-pressed")).toBe("true");
    expect(filter?.textContent?.trim()).toBe("1");
    expect(filter?.getAttribute("aria-label")).toBe("Filtered");
    const newTask = view.container.querySelectorAll<HTMLButtonElement>("[data-all-new-task]");
    expect(newTask).toHaveLength(1);
    expect(newTask[0]?.getAttribute("aria-label")).toBe("New Task");
    expect(newTask[0]?.classList.contains("icon-btn--primary")).toBe(true);
    expect(view.container.querySelector('[data-task="t1"]')).toBeTruthy();
    expect(view.container.querySelector('[data-task="t2"]')).toBeNull();

    // Clicking a card hands the Task to the dialog without changing the view;
    // the filter and the list scroll stay put.
    const body = view.container.querySelector<HTMLDivElement>(".all-tasks__body");
    if (!body) throw new Error("no All Tasks body");
    body.scrollTop = 140;
    flush(() =>
      fireEvent.click(view.container.querySelector<HTMLButtonElement>('[data-task="t1"]')!),
    );
    expect(onOpenTask).toHaveBeenCalledTimes(1);
    const [openedTask, options] = onOpenTask.mock.calls[0] as [
      TaskView,
      {
        origin?: string;
        initialTitle?: string;
        outsideFilter?: (taskId: string) => boolean;
        onClosed?: (taskId: string) => void;
      },
    ];
    expect(openedTask.task).toBe("t1");
    expect(options.origin).toBe("overview");
    expect(options.initialTitle).toBe("Prep launch");
    // The card's related-Task trail can tell whether a Task is outside the
    // active filter: the matching Task is inside, a filtered-out one is outside.
    expect(options.outsideFilter?.("t1")).toBe(false);
    expect(options.outsideFilter?.("t2")).toBe(true);
    expect(options.outsideFilter?.("t3")).toBe(true);
    expect(typeof options.onClosed).toBe("function");
    expect(onOpenBoard).toHaveBeenCalledTimes(1);
    expect(body.scrollTop).toBe(140);

    // Closing the Task card restores focus to the card that is still listed,
    // keeping the active filter.
    flush(() => options.onClosed?.("t1"));
    await waitFor(() =>
      expect(document.activeElement).toBe(
        view.container.querySelector<HTMLButtonElement>('[data-task="t1"]'),
      ),
    );
    expect(view.container.querySelectorAll(".board-lanes__card")).toHaveLength(1);

    // New Task opens the overview form with no target selected and only
    // writable Boards; cancel refreshes the list while keeping filter and scroll.
    const listCallsBefore = command.mock.calls.filter(([name]) => name === "task_list").length;
    flush(() =>
      fireEvent.click(view.container.querySelector<HTMLButtonElement>("[data-all-new-task]")!),
    );
    await waitFor(() => expect(document.querySelector(".task-form")).toBeTruthy());
    const boardSelect = document.querySelector<HTMLSelectElement>('select[name="task_board"]');
    if (!boardSelect) throw new Error("no Board picker in overview create");
    expect(boardSelect.value).toBe("");
    expect([...boardSelect.options].map((option) => option.textContent?.trim())).toEqual([
      "Choose a Group or Board",
      "Design Group",
      "Launch Board",
    ]);
    const cancel = [...document.querySelectorAll<HTMLButtonElement>(".dialog__foot button")].find(
      (button) => button.textContent?.trim() === "Cancel",
    );
    if (!cancel) throw new Error("no Cancel action");
    body.scrollTop = 90;
    flush(() => fireEvent.click(cancel));
    await waitFor(() => expect(document.querySelector(".task-form")).toBeNull());
    await waitFor(() =>
      expect(command.mock.calls.filter(([name]) => name === "task_list").length).toBe(
        listCallsBefore + 1,
      ),
    );
    expect(body.scrollTop).toBe(90);
    // The active filter survived the refresh: only the tagged Task remains.
    expect(view.container.querySelector('[data-task="t1"]')).toBeTruthy();
    expect(view.container.querySelector('[data-task="t3"]')).toBeNull();

    // A Task with an unknown title passes no ID as its initial title.
    const clear = view.container.querySelector<HTMLButtonElement>(".board-lanes__clear");
    if (!clear) throw new Error("no filter clear action");
    flush(() => fireEvent.click(clear));
    await waitFor(() =>
      expect(view.container.querySelectorAll(".board-lanes__card")).toHaveLength(4),
    );
    onOpenTask.mockClear();
    flush(() =>
      fireEvent.click(view.container.querySelector<HTMLButtonElement>('[data-task="t3"]')!),
    );
    expect(onOpenTask).toHaveBeenCalledTimes(1);
    expect(onOpenTask.mock.calls[0]?.[1]).toMatchObject({ origin: "overview" });
    expect(onOpenTask.mock.calls[0]?.[1]?.initialTitle).toBeUndefined();
    // Without a filter nothing sits outside it; the earlier card's closure
    // reads the current filter too, so it stops calling t2 outside as well.
    expect(onOpenTask.mock.calls[0]?.[1]?.outsideFilter?.("t3")).toBe(false);
    expect(options.outsideFilter?.("t2")).toBe(false);
  });

  it("creates a Task from the overview and reloads the list under the active filter", async () => {
    let rows = [task("t1", "launch", { tags: ["design"] })];
    const threadPreviews: Record<string, string> = {
      "m-t1": "Prep launch",
      "m-t2": "New design task",
    };
    const command = vi.fn(async (name: string, args: Record<string, unknown>) => {
      if (name === "task_list") {
        if (args.board === "launch") return rows.filter((row) => row.group === "launch");
        return rows;
      }
      if (name === "group_threads_list") {
        return Object.entries(threadPreviews).map(([id, preview]) => threadSummary(id, preview));
      }
      if (name === "task_create") return { task: "t2", message: "m2" };
      throw new Error(`unexpected ${name}`);
    });
    const onTaskCreated = vi.fn();
    const view = render(() => (
      <AllTasksView
        {...baseProps}
        bots={[bot("bot-1", "Scout")]}
        commands={{ command } as unknown as Commands}
        attention={() => []}
        events={() => 0}
        openings={() => 0}
        onOpenTask={() => {}}
        onTaskCreated={onTaskCreated}
      />
    ));
    await waitFor(() => expect(view.container.querySelector('[data-task="t1"]')).toBeTruthy());

    flush(() =>
      fireEvent.click(view.container.querySelector<HTMLButtonElement>("[data-all-filter]")!),
    );
    const designTag = [...view.container.querySelectorAll<HTMLButtonElement>(".chip")].find(
      (chip) => chip.textContent?.trim() === "design",
    );
    if (!designTag) throw new Error("no design filter chip");
    flush(() => fireEvent.click(designTag));
    await waitFor(() =>
      expect(view.container.querySelectorAll(".board-lanes__card")).toHaveLength(1),
    );
    const body = view.container.querySelector<HTMLDivElement>(".all-tasks__body")!;
    body.scrollTop = 90;

    flush(() =>
      fireEvent.click(view.container.querySelector<HTMLButtonElement>("[data-all-new-task]")!),
    );
    await waitFor(() => expect(document.querySelector(".task-form")).toBeTruthy());
    const boardSelect = document.querySelector<HTMLSelectElement>('select[name="task_board"]');
    if (!boardSelect) throw new Error("no Board picker");
    flush(() => fireEvent.change(boardSelect, { target: { value: "launch" } }));
    await waitFor(() =>
      expect(
        document.querySelector<HTMLSelectElement>('select[name="task_assignee"]')?.textContent,
      ).toContain("Scout"),
    );
    const text = document.querySelector<HTMLTextAreaElement>('textarea[name="task_text"]');
    const tags = document.querySelector<HTMLInputElement>('input[name="task_tags"]');
    if (!text || !tags) throw new Error("missing Task form fields");
    flush(() => fireEvent.input(text, { target: { value: "New design task" } }));
    flush(() => fireEvent.input(tags, { target: { value: "design" } }));
    rows = [...rows, task("t2", "launch", { tags: ["design"] })];
    const form = document.querySelector("form");
    if (!form) throw new Error("no Task form");
    flush(() => fireEvent.submit(form));
    await waitFor(() => expect(onTaskCreated).toHaveBeenCalledTimes(1));

    expect(command).toHaveBeenCalledWith("task_create", {
      group: "launch",
      text: "New design task",
      assignee: null,
      tags: ["design"],
      needs: [],
    });
    expect(onTaskCreated).toHaveBeenCalledWith({
      task: "t2",
      message: "m2",
      board: "launch",
    });
    await waitFor(() => expect(document.querySelector(".task-form")).toBeNull());
    await waitFor(() =>
      expect(view.container.querySelectorAll(".board-lanes__card")).toHaveLength(2),
    );
    expect(view.container.querySelector('[data-task="t2"]')?.textContent).toContain(
      "New design task",
    );
    // Filter and scroll survived the create and its reload.
    expect(view.container.querySelector("[data-all-filter]")?.textContent).toContain("1");
    expect(body.scrollTop).toBe(90);
  });

  it("projects each answerable request once on the Task its explicit relation names", async () => {
    const rows = [
      task("t1", "launch", { active_run: null }),
      task("t2", "g1", { active_run: "r2" }),
      task("t3", "launch"),
      task("t4", "launch", { active_run: "r4" }),
      task("t5", "launch", { active_run: "r5" }),
      task("t6", "launch", { state: "failed" }),
    ];
    const command = vi.fn(async (name: string) => {
      if (name === "task_list") return rows;
      if (name === "group_threads_list") {
        return rows.map((row) => threadSummary(row.thread, `Title ${row.task}`));
      }
      throw new Error(`unexpected ${name}`);
    });
    const [attention, setAttention] = createSignal<AttentionEntry[]>([
      question("q1", "launch", "m-t1", "Which colour?"),
      question("q1", "launch", "m-t1", "Which colour?"),
      question("q2", "launch", "m-t1", "Which size?"),
      approval("a1", "g1", "r2", "Write the report"),
      credential("c1", "launch", "r4", "Vault login"),
      takeover("tk1", "launch", "r5", "Take over the screen"),
      question("q9", "g1", "m-none", "Orphaned request"),
    ]);
    const view = render(() => (
      <AllTasksView
        {...baseProps}
        commands={{ command } as unknown as Commands}
        attention={attention}
        events={() => 0}
        openings={() => 0}
        onOpenTask={() => {}}
      />
    ));
    await waitFor(() =>
      expect(view.container.querySelectorAll(".board-lanes__card")).toHaveLength(6),
    );

    // The lane counts Tasks; requests still count every item on a Task.
    expect(
      view.container.querySelector('[data-lane="attention"] .board-lanes__count')?.textContent,
    ).toBe("6");
    expect(
      [...view.container.querySelectorAll('[data-lane="attention"] [data-task]')].map((card) =>
        card.getAttribute("data-task"),
      ),
    ).toEqual(["t1", "t2", "t4", "t5", "t6", "t3"]);

    const t1 = view.container.querySelector('[data-task="t1"]');
    expect(t1?.querySelector(".board-lanes__request")?.textContent).toContain("Waiting on you · 2");
    expect(t1?.querySelector(".board-lanes__preview")?.textContent).toBe("Which colour?");
    expect(t1?.querySelector(".board-lanes__why")).toBeNull();

    expect(
      view.container.querySelector('[data-task="t2"] .board-lanes__request')?.textContent,
    ).toContain("Waiting for your approval");
    expect(
      view.container.querySelector('[data-task="t2"] .board-lanes__preview')?.textContent,
    ).toBe("Write the report");
    expect(
      view.container.querySelector('[data-task="t4"] .board-lanes__preview')?.textContent,
    ).toBe("Vault login");
    expect(
      view.container.querySelector('[data-task="t4"] .board-lanes__request')?.textContent,
    ).toContain("Waiting on you");
    expect(
      view.container.querySelector('[data-task="t5"] .board-lanes__preview')?.textContent,
    ).toBe("Take over the screen");
    expect(
      view.container.querySelector('[data-task="t5"] .board-lanes__request')?.textContent,
    ).toContain("Waiting on you");

    // A blocked Task with no linked request keeps the plain sentence; the
    // orphaned request is not guessed onto any card.
    const t3 = view.container.querySelector('[data-task="t3"]');
    expect(t3?.querySelector(".board-lanes__request")).toBeNull();
    expect(t3?.querySelector(".board-lanes__why")?.textContent).toContain("Waiting for a reply");
    expect(view.container.textContent).not.toContain("Orphaned request");
    expect(
      view.container.querySelector('[data-task="t6"] .board-lanes__why')?.textContent,
    ).toContain("Run failed");

    // Answering a request removes its chip and restores the blocked sentence.
    flush(() => setAttention([approval("a1", "g1", "r2", "Write the report")]));
    await waitFor(() =>
      expect(view.container.querySelector('[data-task="t1"] .board-lanes__request')).toBeNull(),
    );
    expect(
      view.container.querySelector('[data-task="t1"] .board-lanes__why')?.textContent,
    ).toContain("Waiting for a reply");
    expect(
      view.container.querySelector('[data-task="t2"] .board-lanes__request')?.textContent,
    ).toContain("Waiting for your approval");
  });

  it("shows a recoverable Banner on failure and lists the loaded Tasks on retry", async () => {
    let fail = true;
    const command = vi.fn(async (name: string) => {
      if (name === "task_list") {
        if (fail) throw new Error("network down");
        return [task("t1", "launch")];
      }
      if (name === "group_threads_list") return [threadSummary("m-t1", "Prep launch")];
      throw new Error(`unexpected ${name}`);
    });
    const view = render(() => (
      <AllTasksView
        {...baseProps}
        commands={{ command } as unknown as Commands}
        attention={() => []}
        events={() => 0}
        openings={() => 0}
        onOpenTask={() => {}}
      />
    ));
    await waitFor(() =>
      expect(view.container.querySelector(".banner--error")?.textContent).toContain(
        "The Space cannot complete this request.",
      ),
    );
    // A failure never presents itself as an empty list.
    expect(view.container.querySelector(".empty-state")).toBeNull();
    expect(view.container.querySelector(".board-lanes")).toBeNull();

    fail = false;
    flush(() =>
      fireEvent.click(view.container.querySelector<HTMLButtonElement>("[data-all-retry]")!),
    );
    await waitFor(() => expect(view.container.querySelector('[data-task="t1"]')).toBeTruthy());
    expect(view.container.querySelector(".banner--error")).toBeNull();
    await waitFor(() =>
      expect(view.container.querySelector('[data-task="t1"]')?.textContent).toContain(
        "Prep launch",
      ),
    );
  });

  it("re-reads when events or openings move, and ignores a slower earlier answer", async () => {
    const gates: Array<ReturnType<typeof deferred<TaskView[]>>> = [];
    let calls = 0;
    const command = vi.fn(async (name: string) => {
      if (name === "task_list") {
        calls += 1;
        if (calls === 1) return [task("t0", "launch")];
        const gate = deferred<TaskView[]>();
        gates.push(gate);
        return gate.promise;
      }
      if (name === "group_threads_list") return [];
      throw new Error(`unexpected ${name}`);
    });
    const [events, setEvents] = createSignal(0);
    const [openings, setOpenings] = createSignal(0);
    const view = render(() => (
      <AllTasksView
        {...baseProps}
        commands={{ command } as unknown as Commands}
        attention={() => []}
        events={events}
        openings={openings}
        onOpenTask={() => {}}
      />
    ));
    await waitFor(() => expect(view.container.querySelector('[data-task="t0"]')).toBeTruthy());

    flush(() => setEvents(1));
    await waitFor(() => expect(gates).toHaveLength(1));
    flush(() => setOpenings(1));
    await waitFor(() => expect(gates).toHaveLength(2));

    // The newer read lands first; the older answer arrives late and is dropped.
    gates[1]!.resolve([task("t-new", "launch")]);
    await waitFor(() => expect(view.container.querySelector('[data-task="t-new"]')).toBeTruthy());
    gates[0]!.resolve([task("t-stale", "launch")]);
    await Promise.resolve();
    await Promise.resolve();
    expect(view.container.querySelector('[data-task="t-stale"]')).toBeNull();
    expect(view.container.querySelector('[data-task="t-new"]')).toBeTruthy();
  });

  it("pages through the full task_list with after_task", async () => {
    const firstPage = Array.from({ length: 500 }, (_, index) =>
      task(`p-${String(index).padStart(3, "0")}`, "launch", { state: "ready" }),
    );
    const lastTask = task("last", "launch", { state: "ready" });
    const command = vi.fn(async (name: string, args: Record<string, unknown>) => {
      if (name === "task_list") {
        if (args.after_task === undefined) return firstPage;
        if (args.after_task === "p-499") return [lastTask];
        return [];
      }
      if (name === "group_threads_list") return [];
      throw new Error(`unexpected ${name}`);
    });
    const view = render(() => (
      <AllTasksView
        {...baseProps}
        commands={{ command } as unknown as Commands}
        attention={() => []}
        events={() => 0}
        openings={() => 0}
        onOpenTask={() => {}}
      />
    ));
    await waitFor(() => expect(view.container.querySelector('[data-task="last"]')).toBeTruthy());
    expect(view.container.querySelectorAll(".board-lanes__card")).toHaveLength(501);
    expect(command).toHaveBeenCalledWith("task_list", { limit: 500 });
    expect(command).toHaveBeenCalledWith("task_list", {
      limit: 500,
      after_task: "p-499",
    });
    // A complete read hides the partial-list note.
    expect(view.container.querySelector(".all-tasks__banner")).toBeNull();
  });

  it("hides New Task without a writable target and shows the overview empty state", async () => {
    const command = vi.fn(async (name: string) => {
      if (name === "task_list") return [];
      if (name === "group_threads_list") return [];
      throw new Error(`unexpected ${name}`);
    });
    const view = render(() => (
      <AllTasksView
        {...baseProps}
        groups={[]}
        boards={[quiet, legacy]}
        archivedBoards={[oldBoard]}
        commands={{ command } as unknown as Commands}
        attention={() => []}
        events={() => 0}
        openings={() => 0}
        onOpenTask={() => {}}
      />
    ));
    await waitFor(() => expect(view.container.querySelector(".empty-state")).toBeTruthy());
    expect(view.container.querySelector(".empty-state")?.textContent).toContain(
      "No readable Tasks yet.",
    );
    expect(view.container.querySelector(".empty-state")?.textContent).toContain(
      "Tasks you can read in your Groups and Boards appear here.",
    );
    expect(view.container.querySelector("[data-all-new-task]")).toBeNull();
    // Filter stays reachable so the empty list can still open its panel.
    expect(view.container.querySelector("[data-all-filter]")).toBeTruthy();
  });

  it("keeps the filter summary above the scrolling Task list", async () => {
    const rows = [
      task("t1", "launch", { tags: ["design"] }),
      task("t2", "launch", { tags: ["review"] }),
    ];
    const command = vi.fn(async (name: string) => {
      if (name === "task_list") return rows;
      if (name === "group_threads_list") {
        return [threadSummary("m-t1", "Prep launch"), threadSummary("m-t2", "Design review")];
      }
      throw new Error(`unexpected ${name}`);
    });
    const view = render(() => (
      <AllTasksView
        {...baseProps}
        commands={{ command } as unknown as Commands}
        attention={() => []}
        events={() => 0}
        openings={() => 0}
        onOpenTask={() => {}}
      />
    ));
    await waitFor(() =>
      expect(view.container.querySelectorAll(".board-lanes__card")).toHaveLength(2),
    );
    const body = view.container.querySelector(".all-tasks__body");
    if (!body) throw new Error("no All Tasks body");

    flush(() =>
      fireEvent.click(view.container.querySelector<HTMLButtonElement>("[data-all-filter]")!),
    );
    await waitFor(() =>
      expect(view.container.querySelector(".board-lanes__filter-panel")).toBeTruthy(),
    );
    expect(body.contains(view.container.querySelector(".board-lanes__filter-panel"))).toBe(false);
    const design = [...view.container.querySelectorAll<HTMLButtonElement>(".chip")].find(
      (known) => known.textContent?.trim() === "design",
    );
    flush(() => fireEvent.click(design!));
    await waitFor(() =>
      expect(view.container.querySelectorAll(".board-lanes__card")).toHaveLength(1),
    );

    // Folding the panel leaves the active filter and its count above the scroll
    // port, where a long list cannot scroll them away.
    flush(() =>
      fireEvent.click(view.container.querySelector<HTMLButtonElement>("[data-all-filter]")!),
    );
    await waitFor(() =>
      expect(view.container.querySelector(".board-lanes__filter-panel")).toBeNull(),
    );
    const summary = view.container.querySelector<HTMLButtonElement>(".task-filter__open");
    expect(summary?.textContent).toContain("design");
    expect(summary?.textContent).toContain("1 shown");
    expect(body.contains(summary)).toBe(false);

    flush(() => fireEvent.click(summary!));
    await waitFor(() =>
      expect(view.container.querySelector(".board-lanes__filter-panel")).toBeTruthy(),
    );
    expect(body.contains(view.container.querySelector(".board-lanes__filter-panel"))).toBe(false);
  });
});

describe("AllTasksView quick menu", () => {
  it("opens, jumps to the source, edits, and refreshes from a card's menu", async () => {
    const rows = [
      task("t1", "launch", { state: "claimed", active_run: "run-1", tags: ["design"] }),
      task("t2", "g1", { tags: ["review"] }),
    ];
    const calls: Array<[string, Record<string, unknown>]> = [];
    const command = vi.fn(async (name: string, args: Record<string, unknown>) => {
      calls.push([name, args]);
      if (name === "task_list") return rows;
      if (name === "group_threads_list") {
        return [threadSummary("m-t1", "Prep launch"), threadSummary("m-t2", "Design review")];
      }
      if (name === "task_update" || name === "run_stop") return {};
      throw new Error(`unexpected ${name}`);
    });
    const onOpenTask = vi.fn();
    const onOpenSource = vi.fn();
    const onOpenBoard = vi.fn();
    const view = render(() => (
      <AllTasksView
        {...baseProps}
        commands={{ command } as unknown as Commands}
        attention={() => []}
        events={() => 0}
        openings={() => 0}
        onOpenTask={onOpenTask}
        onOpenSource={onOpenSource}
        onOpenBoard={onOpenBoard}
      />
    ));
    await waitFor(() =>
      expect(view.container.querySelectorAll(".board-lanes__card")).toHaveLength(2),
    );
    await waitFor(() =>
      expect(view.container.querySelector('[data-task="t2"]')?.textContent).toContain(
        "Design review",
      ),
    );

    // Open Task hands the Task to the dialog.
    flush(() => fireEvent.click(view.container.querySelector('[data-task-menu="t1"]')!));
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeTruthy());
    expect(document.querySelector('[data-task-menu-action="source"]')?.textContent).toContain(
      "View in its Board",
    );
    flush(() => fireEvent.click(document.querySelector('[data-task-menu-action="open"]')!));
    expect(onOpenTask).toHaveBeenCalledTimes(1);
    expect((onOpenTask.mock.calls[0]![0] as TaskView).task).toBe("t1");
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeNull());

    // A Board's source jumps through the page's own callback.
    flush(() => fireEvent.click(view.container.querySelector('[data-task-menu="t1"]')!));
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeTruthy());
    flush(() => fireEvent.click(document.querySelector('[data-task-menu-action="source"]')!));
    expect(onOpenSource).toHaveBeenCalledTimes(1);
    expect((onOpenSource.mock.calls[0]![0] as TaskView).task).toBe("t1");
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeNull());

    // A Group source keeps the Group wording.
    flush(() => fireEvent.click(view.container.querySelector('[data-task-menu="t2"]')!));
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeTruthy());
    expect(document.querySelector('[data-task-menu-action="source"]')?.textContent).toContain(
      "Open Group Thread",
    );
    flush(() => fireEvent.click(document.querySelector('[data-task-menu-action="source"]')!));
    expect((onOpenSource.mock.calls.at(-1)![0] as TaskView).task).toBe("t2");
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeNull());

    // Edit opens the Task form over the list; saving rereads the Task list and
    // keeps the list's scroll position.
    const body = view.container.querySelector<HTMLDivElement>(".all-tasks__body")!;
    body.scrollTop = 120;
    const listCallsBefore = calls.filter(([name]) => name === "task_list").length;
    flush(() => fireEvent.click(view.container.querySelector('[data-task-menu="t2"]')!));
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeTruthy());
    flush(() => fireEvent.click(document.querySelector('[data-task-menu-action="edit"]')!));
    await waitFor(() => expect(document.querySelector(".task-form")).toBeTruthy());
    expect(document.querySelector(".task-form")?.textContent).toContain("Edit Task");
    const tags = document.querySelector<HTMLInputElement>('.task-form input[name="task_tags"]');
    if (!tags) throw new Error("no Task tags field");
    flush(() => fireEvent.input(tags, { target: { value: "review, urgent" } }));
    const form = document.querySelector<HTMLFormElement>(".task-form form");
    if (!form) throw new Error("no edit Task form");
    flush(() => fireEvent.submit(form));
    await waitFor(() =>
      expect(calls).toContainEqual(["task_update", { task: "t2", tags: ["review", "urgent"] }]),
    );
    await waitFor(() => expect(document.querySelector(".task-form")).toBeNull());
    await waitFor(() =>
      expect(calls.filter(([name]) => name === "task_list").length).toBe(listCallsBefore + 1),
    );
    expect(body.scrollTop).toBe(120);

    // Stop runs through the same menu and asks the view to reread its Tasks.
    const beforeStop = calls.filter(([name]) => name === "task_list").length;
    flush(() => fireEvent.click(view.container.querySelector('[data-task-menu="t1"]')!));
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeTruthy());
    flush(() => fireEvent.click(document.querySelector('[data-task-menu-action="stop"]')!));
    await waitFor(() => expect(calls).toContainEqual(["run_stop", { run: "run-1" }]));
    await waitFor(() =>
      expect(calls.filter(([name]) => name === "task_list").length).toBe(beforeStop + 1),
    );
    expect(onOpenBoard).not.toHaveBeenCalled();
  });

  it("falls back to the Board switcher for a Board source and hides a Group source without a source callback", async () => {
    const rows = [task("t1", "launch", { state: "ready" }), task("t2", "g1", { state: "ready" })];
    const command = vi.fn(async (name: string) => {
      if (name === "task_list") return rows;
      if (name === "group_threads_list") {
        return [threadSummary("m-t1", "Prep launch"), threadSummary("m-t2", "Design review")];
      }
      throw new Error(`unexpected ${name}`);
    });
    const onOpenBoard = vi.fn();
    const view = render(() => (
      <AllTasksView
        {...baseProps}
        commands={{ command } as unknown as Commands}
        attention={() => []}
        events={() => 0}
        openings={() => 0}
        onOpenTask={() => {}}
        onOpenBoard={onOpenBoard}
      />
    ));
    await waitFor(() =>
      expect(view.container.querySelectorAll(".board-lanes__card")).toHaveLength(2),
    );
    await waitFor(() =>
      expect(view.container.querySelector('[data-task="t2"]')?.textContent).toContain(
        "Design review",
      ),
    );

    // Without the page's callback a Board source still opens its Board.
    flush(() => fireEvent.click(view.container.querySelector('[data-task-menu="t1"]')!));
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeTruthy());
    const boardSource = document.querySelector<HTMLButtonElement>(
      '[data-task-menu-action="source"]',
    );
    expect(boardSource?.textContent).toContain("View in its Board");
    flush(() => fireEvent.click(boardSource!));
    expect(onOpenBoard).toHaveBeenCalledWith("launch");
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeNull());

    // A Group source has no destination on this surface, so the item is hidden
    // while the other actions stay available.
    flush(() => fireEvent.click(view.container.querySelector('[data-task-menu="t2"]')!));
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeTruthy());
    expect(document.querySelector('[data-task-menu-action="source"]')).toBeNull();
    expect(document.querySelector('[data-task-menu-action="open"]')).toBeTruthy();
  });

  it("still shows the error banner when events() ticks between sole-Bot task_update and a failing task_set_state", async () => {
    const [events, setEvents] = createSignal(0);
    const singleBotGroup: Group = {
      ...designGroup,
      members: [
        { member: { kind: "user", id: "u1" }, role: "manage" },
        { member: { kind: "bot", id: "bot-1" }, role: "post" },
      ],
    };
    const draftTask = task("t-draft", "g1", { state: "draft", assignee: null });
    const failure = new Error("cannot move task to ready");
    const command = vi.fn(async (name: string) => {
      if (name === "task_list") return [draftTask];
      if (name === "group_threads_list") return [threadSummary("m-t-draft", "Draft work")];
      if (name === "task_update") {
        // Simulate live neha.task.updated arriving and triggering load() -> ++generation.
        setEvents((count) => count + 1);
        return {};
      }
      if (name === "task_set_state") {
        throw failure;
      }
      throw new Error(`unexpected ${name}`);
    });
    const view = render(() => (
      <AllTasksView
        {...baseProps}
        groups={[singleBotGroup]}
        bots={[bot("bot-1", "Scout")]}
        commands={{ command } as unknown as Commands}
        attention={() => []}
        events={events}
        openings={() => 0}
        onOpenTask={() => {}}
      />
    ));
    await waitFor(() => expect(view.container.querySelector('[data-task="t-draft"]')).toBeTruthy());

    flush(() => fireEvent.click(view.container.querySelector('[data-task-menu="t-draft"]')!));
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeTruthy());
    const readyAction = document.querySelector<HTMLButtonElement>(
      '[data-task-menu-action="set-ready"]',
    );
    if (!readyAction) throw new Error("no set-ready menu action");
    flush(() => fireEvent.click(readyAction));

    await waitFor(() => expect(view.getByRole("alert").textContent).toContain(messageFor(failure)));
    expect(command).toHaveBeenCalledWith("task_update", { task: "t-draft", assignee: "bot-1" });
    expect(command).toHaveBeenCalledWith("task_set_state", { task: "t-draft", state: "ready" });
  });
  it("opens archived Tasks from the All Tasks archive entry", async () => {
    const active = task("t-active", "launch", { state: "ready", title: "Active work" });
    const archived = task("t-archived", "launch", {
      state: "completed",
      title: "Old work",
      archived_at: "2026-01-02T00:00:00.000Z",
    });
    const command = vi.fn(async (name: string, args?: Record<string, unknown>) => {
      if (name === "task_list") {
        return args?.archived === "only" ? [archived] : [active];
      }
      if (name === "group_threads_list") return [];
      throw new Error(`unexpected ${name}`);
    });
    const view = render(() => (
      <AllTasksView
        {...baseProps}
        commands={{ command } as unknown as Commands}
        attention={() => []}
        events={() => 0}
        openings={() => 0}
        onOpenTask={() => {}}
      />
    ));
    await waitFor(() =>
      expect(view.container.querySelector('[data-task="t-active"]')).toBeTruthy(),
    );
    const entry = await waitFor(() =>
      view.getByRole<HTMLButtonElement>("button", { name: "View archived" }),
    );
    flush(() => fireEvent.click(entry));
    await waitFor(() =>
      expect(view.container.querySelector('[data-archived-task="t-archived"]')).toBeTruthy(),
    );
    expect(command).toHaveBeenCalledWith("task_list", { archived: "only" });
    expect(
      command.mock.calls.filter(
        ([name, args]) =>
          name === "group_threads_list" &&
          (args as { archived?: string } | undefined)?.archived === "only",
      ),
    ).toHaveLength(0);
  });

  it("keeps standalone archive focus at baseline and never steals an external focus", async () => {
    const active = task("t-active", "launch", { state: "ready", title: "Active work" });
    const archived = task("t-archived", "launch", {
      state: "completed",
      title: "Old work",
      archived_at: "2026-01-02T00:00:00.000Z",
    });
    const command = vi.fn(async (name: string, args?: Record<string, unknown>) => {
      if (name === "task_list") {
        return args?.archived === "only" ? [archived] : [active];
      }
      if (name === "group_threads_list") return [];
      throw new Error(`unexpected ${name}`);
    });
    const view = render(() => (
      <AllTasksView
        {...baseProps}
        commands={{ command } as unknown as Commands}
        attention={() => []}
        events={() => 0}
        openings={() => 0}
        onOpenTask={() => {}}
      />
    ));
    await waitFor(() =>
      expect(view.container.querySelector('[data-task="t-active"]')).toBeTruthy(),
    );
    const entry = await waitFor(() =>
      view.getByRole<HTMLButtonElement>("button", { name: "View archived" }),
    );
    const outside = document.createElement("button");
    outside.type = "button";
    outside.textContent = "Outside";
    document.body.append(outside);
    try {
      outside.focus();
      flush(() => fireEvent.click(entry));
      await waitFor(() =>
        expect(view.container.querySelector('[data-archived-task="t-archived"]')).toBeTruthy(),
      );
      expect(document.activeElement).toBe(outside);
      const back = view.getByRole<HTMLButtonElement>("button", { name: "Back to Tasks" });
      expect(document.activeElement).not.toBe(back);
      flush(() => fireEvent.click(back));
      await waitFor(() => expect(back.isConnected).toBe(false));
      expect(document.activeElement).toBe(outside);
    } finally {
      outside.remove();
    }
  });

  it("keeps the archived entry when every Task is archived and refreshes loaded archived Tasks", async () => {
    const archived = task("t-archived", "launch", {
      state: "completed",
      title: "Old work",
      archived_at: "2026-01-02T00:00:00.000Z",
    });
    const [events, setEvents] = createSignal(0);
    const command = vi.fn(async (name: string, args?: Record<string, unknown>) => {
      if (name === "task_list") return args?.archived === "only" ? [archived] : [];
      if (name === "group_threads_list") return [];
      throw new Error(`unexpected ${name}`);
    });
    const view = render(() => (
      <AllTasksView
        {...baseProps}
        boards={[board("launch", "Launch Board", { has_archived_tasks: true })]}
        archivedBoards={[]}
        groups={[]}
        commands={{ command } as unknown as Commands}
        attention={() => []}
        events={events}
        openings={() => 0}
        onOpenTask={() => {}}
      />
    ));
    const entry = await waitFor(() =>
      view.getByRole<HTMLButtonElement>("button", { name: "View archived" }),
    );
    flush(() => fireEvent.click(entry));
    await waitFor(() =>
      expect(view.container.querySelector('[data-archived-task="t-archived"]')).toBeTruthy(),
    );
    const archivedReads = () =>
      command.mock.calls.filter(
        ([name, args]) =>
          name === "task_list" && (args as { archived?: string } | undefined)?.archived === "only",
      ).length;
    const before = archivedReads();
    flush(() => setEvents((count) => count + 1));
    await waitFor(() => expect(archivedReads()).toBeGreaterThan(before));
  });

  it("names archived Tasks without explicit titles from archived Thread previews", async () => {
    const archived = task("t-archived", "launch", {
      state: "completed",
      archived_at: "2026-01-02T00:00:00.000Z",
    });
    const command = vi.fn(async (name: string, args?: Record<string, unknown>) => {
      if (name === "task_list") return args?.archived === "only" ? [archived] : [];
      if (name === "group_threads_list") {
        if (args?.archived === "only") {
          return [threadSummary("m-t-archived", "Archived preview")];
        }
        return [];
      }
      throw new Error(`unexpected ${name}`);
    });
    const view = render(() => (
      <AllTasksView
        {...baseProps}
        boards={[board("launch", "Launch Board", { has_archived_tasks: true })]}
        archivedBoards={[]}
        groups={[]}
        commands={{ command } as unknown as Commands}
        attention={() => []}
        events={() => 0}
        openings={() => 0}
        onOpenTask={() => {}}
      />
    ));
    const entry = await waitFor(() =>
      view.getByRole<HTMLButtonElement>("button", { name: "View archived" }),
    );
    flush(() => fireEvent.click(entry));
    await waitFor(() =>
      expect(
        view.container.querySelector('[data-archived-task="t-archived"]')?.textContent,
      ).toContain("Archived preview"),
    );
    expect(command).toHaveBeenCalledWith("group_threads_list", {
      group: "launch",
      archived: "only",
      threads: ["m-t-archived"],
    });
  });

  it("reloads on live active_runs or background changes for referenced Groups without double-loading on mount", async () => {
    const otherGroup: Group = {
      ...designGroup,
      id: "g-other",
      name: "Other Group",
      active_runs: [],
    };
    const [groups, setGroups] = createSignal<Group[]>([designGroup, otherGroup]);
    const command = vi.fn(async (name: string) => {
      if (name === "task_list") return [task("t1", "g1", { state: "in_progress" })];
      if (name === "group_threads_list") return [threadSummary("m-t1", "Design work")];
      throw new Error(`unexpected ${name}`);
    });
    const view = render(() => (
      <AllTasksView
        {...baseProps}
        groups={groups()}
        commands={{ command } as unknown as Commands}
        attention={() => []}
        events={() => 0}
        openings={() => 0}
        onOpenTask={() => {}}
      />
    ));
    const taskListCalls = () => command.mock.calls.filter(([name]) => name === "task_list").length;

    await waitFor(() => expect(view.container.querySelector('[data-task="t1"]')).toBeTruthy());
    expect(taskListCalls()).toBe(1);

    // Unrelated Group active_runs change must not trigger a reload.
    flush(() =>
      setGroups([
        designGroup,
        {
          ...otherGroup,
          active_runs: [{ run: "r-other", bot: "bot-1", thread_id: "m-other", status: "running" }],
        },
      ]),
    );
    await Promise.resolve();
    expect(taskListCalls()).toBe(1);

    // Referenced Group active_runs change triggers a reload.
    flush(() =>
      setGroups([
        {
          ...designGroup,
          active_runs: [{ run: "r-1", bot: "bot-1", thread_id: "m-t1", status: "running" }],
        },
        otherGroup,
      ]),
    );
    await waitFor(() => expect(taskListCalls()).toBe(2));

    // Referenced Group background change triggers a reload.
    flush(() =>
      setGroups([
        {
          ...designGroup,
          active_runs: [{ run: "r-1", bot: "bot-1", thread_id: "m-t1", status: "running" }],
          background: [{ subagent: "s1", title: "Sub", status: "running", run: "sub-1" }],
        },
        otherGroup,
      ]),
    );
    await waitFor(() => expect(taskListCalls()).toBe(3));
  });
});
