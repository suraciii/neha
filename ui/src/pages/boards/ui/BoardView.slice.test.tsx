// BoardView slice tests backed by an isolated fake Space.

import { fireEvent, render, waitFor, within } from "@solidjs/testing-library";
import { createSignal, flush, Show } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import type {
  AttentionEntry,
  BoardView as Board,
  Commands,
  Message,
  NotificationScope,
  QuestionView,
  TaskView,
  ThreadSummary,
  User,
} from "@/shared/api";
import { ProtocolError } from "@/shared/api";
import type { TaskOpenOptions } from "@/shared/lib/domain";
import { createFakeSpace, fileOf } from "@/test/fakeSpace";
import { desktop, drain, mobile, stubApi, useView } from "@/test/view";
import { type BoardDetailCache, createBoardDetailCache } from "../model/boardDetailCache";
import BoardView from "./BoardView";
import TaskDialog from "./TaskDialog";

const fake = createFakeSpace();
useView(fake.space);

function boardFixture(overrides: Partial<Board> = {}): Board {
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

function questionAttention(question: QuestionView, botName = "Quill"): AttentionEntry {
  return {
    kind: "question",
    conversation: null,
    conversationId: question.chat,
    bot: question.bot,
    botName,
    detail: question.input.text,
    question,
  };
}

interface MountedBoard {
  view: ReturnType<typeof render>;
  commands: Commands;
  setBoardId: (id: string) => void;
  setAttention: (items: AttentionEntry[]) => void;
  bumpEvents: () => void;
}

function mountBoardView(
  options: {
    boardId?: string;
    attention?: AttentionEntry[];
    detailCache?: BoardDetailCache;
    storeTasks?: () => TaskView[];
    storeTasksLoaded?: () => boolean;
  } = {},
): MountedBoard {
  stubApi({ space: fake.space });
  fake.serveFiles();
  const commands = fake.createCommands() as unknown as Commands;
  const [boardId, setBoardId] = createSignal(options.boardId ?? "board1");
  const [events, setEvents] = createSignal(0);
  const [attention, setAttention] = createSignal<AttentionEntry[]>(options.attention ?? []);
  const [mutedBoards, setMutedBoards] = createSignal<Record<string, boolean>>({});
  const [busyBoards, setBusyBoards] = createSignal<Record<string, boolean>>({});
  const [openTask, setOpenTask] = createSignal<{
    task: TaskView;
    options?: TaskOpenOptions;
    board?: Board;
  } | null>(null);

  const scopeKey = (scope: NotificationScope) =>
    scope.kind === "board" ? `board:${scope.board}` : scope.kind;

  const view = render(() => (
    <>
      <BoardView
        boardId={boardId()}
        focus={null}
        account={fake.space.account}
        boards={fake.space.boards}
        users={fake.space.users as unknown as User[]}
        bots={[fake.space.bot, ...fake.space.extraBots]}
        computers={fake.space.computers}
        attention={attention()}
        commands={commands}
        detailCache={options.detailCache}
        storeTasks={options.storeTasks}
        storeTasksLoaded={options.storeTasksLoaded}
        events={events}
        openings={0}
        pageEvents={0}
        notificationMuted={(scope) => mutedBoards()[scopeKey(scope)] === true}
        notificationBusy={(scope) => busyBoards()[scopeKey(scope)] === true}
        onNotificationMute={async (scope, muted) => {
          const key = scopeKey(scope);
          setBusyBoards((prev) => ({ ...prev, [key]: true }));
          try {
            await commands.command("notification_mute", { scope, muted });
            setMutedBoards((prev) => ({ ...prev, [key]: muted }));
            return true;
          } catch {
            return false;
          } finally {
            setBusyBoards((prev) => ({ ...prev, [key]: false }));
          }
        }}
        refreshBoards={async () => true}
        onBack={() => {}}
        onNavigate={() => {}}
        onOpenBoard={(id) => setBoardId(id)}
        onOpenTask={(task, opts, board) => {
          setOpenTask({ task, options: opts, board });
        }}
      />
      <Show when={openTask()} keyed>
        {(active) => (
          <TaskDialog
            target={{
              kind: "board",
              container: active.task.group,
              task: active.task.task,
              thread: active.task.thread,
            }}
            initialTask={active.task}
            initialTitle={active.options?.initialTitle ?? null}
            account={fake.space.account}
            boards={fake.space.boards}
            groups={[]}
            users={fake.space.users as unknown as User[]}
            bots={[fake.space.bot, ...fake.space.extraBots]}
            computers={fake.space.computers}
            credentials={[]}
            vaultEntries={[]}
            commands={commands}
            events={events}
            pageEvents={0}
            onVaultChanged={() => {}}
            onOpenBotChat={() => {}}
            onOpenSource={() => {}}
            outsideFilter={active.options?.outsideFilter}
            onTaskChanged={() => setEvents((count) => count + 1)}
            onClose={() => {
              setOpenTask(null);
              active.options?.onClosed?.(active.task.task);
            }}
          />
        )}
      </Show>
    </>
  ));

  return {
    view,
    commands,
    setBoardId,
    setAttention,
    bumpEvents: () => setEvents((count) => count + 1),
  };
}

function getTaskDialog(): HTMLElement {
  const dialog = document.querySelector<HTMLElement>('[role="dialog"][data-task]');
  if (!dialog) throw new Error("no Task dialog");
  return dialog;
}

function closeTaskDialog(): void {
  flush(() => fireEvent.click(within(getTaskDialog()).getByRole("button", { name: "Close Task" })));
}

async function openBoardMore(name = "Launch Board"): Promise<HTMLElement> {
  const trigger = within(document.body).getByRole<HTMLButtonElement>("button", {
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

async function boardAction(label: string, name = "Launch Board"): Promise<void> {
  const menu = await openBoardMore(name);
  flush(() => fireEvent.click(within(menu).getByRole("menuitem", { name: label })));
  await waitFor(() => expect(menu.isConnected).toBe(false));
}

describe("BoardView slice", () => {
  it("opens Tasks in working lanes, filters them, creates one, and replies in its Thread", async () => {
    fake.space.extraBots = [fake.space.otherBot];
    fake.space.boards = [boardFixture()];
    fake.space.groupMessages = [
      messageFixture("m1", "Prep launch"),
      messageFixture("m2", "Wait on budget", "board1", { author: { kind: "bot", id: "b2" } }),
    ];
    fake.space.groupThreads = fake.space.groupMessages.map(threadFixture);
    fake.space.tasks = [
      taskFixture("t1", "m1", "ready", { tags: ["design"] }),
      taskFixture("t2", "m2", "blocked", { assignee: "b2" }),
    ];
    const { view } = mountBoardView();

    await waitFor(() =>
      expect(view.container.querySelectorAll("button[data-task]")).toHaveLength(2),
    );
    const todoLane = view.container.querySelector('[data-lane="todo"]')!;
    const attentionLane = view.container.querySelector('[data-lane="attention"]')!;
    expect(todoLane.textContent).toContain("To start");
    expect(todoLane.textContent).toContain("Ready to claim");
    expect(attentionLane.textContent).toContain("Needs attention");
    expect(attentionLane.textContent).toContain("Waiting for a reply");

    // The filter panel lives above the scrolling tabpanel and narrows without a command.
    flush(() => fireEvent.click(view.getByRole("button", { name: "Filter" })));
    const filterPanel = await waitFor(() => {
      const found = document.getElementById("board-task-filter-panel");
      if (!found) throw new Error("no filter panel");
      return found;
    });
    const tabpanel = view.getByRole("tabpanel");
    expect(tabpanel.contains(filterPanel)).toBe(false);
    flush(() => fireEvent.click(within(filterPanel).getByRole("button", { name: "design" })));
    await waitFor(() =>
      expect(view.container.querySelectorAll("button[data-task]")).toHaveLength(1),
    );
    expect(view.container.querySelector('[data-task="t1"]')?.textContent).toContain("Prep launch");
    expect(view.getByRole("button", { name: "Filtered" })).toBeTruthy();

    // Opening the Task shows its card above the Board's lanes and filter; replying sends to Space.
    flush(() =>
      fireEvent.click(view.container.querySelector<HTMLButtonElement>('[data-task="t1"]')!),
    );
    await waitFor(() =>
      expect(within(getTaskDialog()).getByRole("heading", { level: 1 }).textContent).toBe(
        "Prep launch",
      ),
    );
    const reply = await waitFor(() => {
      const input = getTaskDialog().querySelector<HTMLTextAreaElement>(
        'textarea[name="task_reply"]',
      );
      if (!input) throw new Error("no reply textarea");
      return input;
    });
    flush(() => fireEvent.input(reply, { target: { value: "On it" } }));
    flush(() => fireEvent.click(within(getTaskDialog()).getByRole("button", { name: "Reply" })));
    await waitFor(() =>
      expect(fake.space.sent.at(-1)).toEqual(
        expect.objectContaining({ chat: "board1", text: "On it", reply_to: "m1" }),
      ),
    );
    await waitFor(() => expect(getTaskDialog().textContent).toContain("On it"));

    // Closing returns focus to the Task card and keeps the collapsed filter summary across tabs.
    closeTaskDialog();
    await waitFor(() => expect(document.querySelector('[role="dialog"][data-task]')).toBeNull());
    await waitFor(() =>
      expect(document.activeElement).toBe(view.container.querySelector('[data-task="t1"]')),
    );
    expect(document.getElementById("board-task-filter-panel")).toBeNull();
    const summaryButton = view.getByRole("button", { name: "Change filters: design" });
    expect(summaryButton.textContent).toContain("1 shown");
    expect(tabpanel.contains(summaryButton)).toBe(false);

    flush(() => fireEvent.click(view.getByRole("tab", { name: "Canvas" })));
    await waitFor(() => expect(view.getByRole("region", { name: "Canvas" })).toBeTruthy());
    expect(view.queryByRole("button", { name: "Change filters: design" })).toBeNull();

    flush(() => fireEvent.click(view.getByRole("tab", { name: "Tasks" })));
    await waitFor(() =>
      expect(view.container.querySelectorAll("button[data-task]")).toHaveLength(1),
    );
    expect(view.getByRole("button", { name: "Filtered" })).toBeTruthy();
    flush(() => fireEvent.click(view.getByRole("button", { name: "Filtered" })));
    await waitFor(() => expect(document.getElementById("board-task-filter-panel")).toBeTruthy());
    flush(() => fireEvent.click(view.getByRole("button", { name: "Clear filters" })));
    await waitFor(() =>
      expect(view.container.querySelectorAll("button[data-task]")).toHaveLength(2),
    );
    expect(view.getByRole("button", { name: "Filter" })).toBeTruthy();

    // Creating a new Task submits task_create.
    flush(() => fireEvent.click(view.getByRole("button", { name: "New Task" })));
    const formDialog = await waitFor(() => within(document.body).getByRole("dialog"));
    const textarea = formDialog.querySelector<HTMLTextAreaElement>("textarea")!;
    flush(() => fireEvent.input(textarea, { target: { value: "Ship the Board" } }));
    fireEvent.submit(formDialog.querySelector("form")!);
    await waitFor(() =>
      expect(fake.space.taskCreates.at(-1)).toEqual({
        group: "board1",
        text: "Ship the Board",
        assignee: null,
        tags: [],
        needs: [],
      }),
    );
  });

  it("groups every Task state into one lane and folds canceled work below", async () => {
    fake.space.extraBots = [fake.space.otherBot];
    fake.space.boards = [boardFixture()];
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
    fake.space.groupMessages = titles.map((title, index) => messageFixture(`m${index + 1}`, title));
    fake.space.groupThreads = fake.space.groupMessages.map(threadFixture);
    fake.space.tasks = [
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
    const { view } = mountBoardView();
    await waitFor(() =>
      expect(view.container.querySelectorAll("button[data-task]")).toHaveLength(9),
    );

    const cardsIn = (lane: string) =>
      view.container.querySelectorAll(`[data-lane="${lane}"] button[data-task]`).length;
    expect(cardsIn("todo")).toBe(4);
    expect(cardsIn("doing")).toBe(1);
    expect(cardsIn("attention")).toBe(2);
    expect(cardsIn("done")).toBe(1);

    expect(view.container.querySelector('[data-task="t1"]')?.textContent).toContain("Plan B");
    expect(view.container.querySelector('[data-task="t3"]')?.textContent).toContain("Quill");
    expect(view.container.querySelector('[data-task="t3"]')?.textContent).not.toContain("%");
    expect(view.container.querySelector('[data-task="t4"]')?.textContent).toContain(
      "Waiting for a reply",
    );
    expect(view.container.querySelector('[data-task="t5"]')?.textContent).toContain("Run failed");
    expect(view.container.querySelector('[data-task="t8"]')?.textContent).toContain(
      "Waiting on 2 prerequisites",
    );
    expect(view.container.querySelector('[data-task="t9"]')?.textContent).toContain(
      "Waiting on prerequisites",
    );
    expect(view.container.querySelector('[data-task="t6"]')?.textContent).toContain(
      "Bot unavailable",
    );
    expect(view.container.textContent).not.toContain("b404");

    // Canceled stays folded until it is the only work the filter leaves, without Space commands.
    const canceled = view.container.querySelector<HTMLDetailsElement>("details")!;
    expect(canceled.open).toBe(false);
    const askedBefore = fake.space.asked.length;
    flush(() => fireEvent.click(view.getByRole("button", { name: "Filter" })));
    const panel = await waitFor(() => document.getElementById("board-task-filter-panel")!);
    flush(() => fireEvent.click(within(panel).getByRole("button", { name: "scope" })));
    await waitFor(() =>
      expect(view.container.querySelectorAll("button[data-task]")).toHaveLength(1),
    );
    expect(canceled.open).toBe(true);
    expect(view.container.querySelector('[data-task="t7"]')).toBeTruthy();
    expect(fake.space.asked.length).toBe(askedBefore);
  });

  it("stacks the lanes on a phone, preserves scroll, and returns focus to the Task", async () => {
    mobile();
    fake.space.boards = [boardFixture()];
    fake.space.groupMessages = [
      messageFixture("m1", "Prep launch"),
      messageFixture("m2", "Wait on budget"),
    ];
    fake.space.groupThreads = fake.space.groupMessages.map(threadFixture);
    fake.space.tasks = [taskFixture("t1", "m1", "ready"), taskFixture("t2", "m2", "blocked")];
    const { view } = mountBoardView();
    await waitFor(() =>
      expect(view.container.querySelectorAll("button[data-task]")).toHaveLength(2),
    );

    expect(
      [...view.container.querySelectorAll("[data-lane]")].map((lane) =>
        lane.getAttribute("data-lane"),
      ),
    ).toEqual(["attention", "todo"]);

    const body = view.getByRole("tabpanel");
    body.scrollTop = 180;
    flush(() =>
      fireEvent.click(view.container.querySelector<HTMLButtonElement>('[data-task="t1"]')!),
    );
    await waitFor(() =>
      expect(within(getTaskDialog()).getByRole("heading", { level: 1 }).textContent).toBe(
        "Prep launch",
      ),
    );
    expect(getTaskDialog().textContent).toContain("Ready");
    expect(getTaskDialog().textContent).toContain("Owned by");

    // Open Edit from More and Cancel back to the Task card.
    flush(() =>
      fireEvent.click(within(getTaskDialog()).getByRole("button", { name: /More actions/ })),
    );
    const edit = await waitFor(() => {
      const found = document.querySelector<HTMLButtonElement>('[data-task-action="edit"]');
      if (!found) throw new Error("no edit item");
      return found;
    });
    flush(() => fireEvent.click(edit));
    const formInput = await waitFor(() => {
      const found = document.querySelector<HTMLInputElement>('input[name="task_tags"]');
      if (!found) throw new Error("no task tags input");
      return found;
    });
    const formDialog = formInput.closest<HTMLElement>('[role="dialog"]')!;
    flush(() => fireEvent.click(within(formDialog).getByRole("button", { name: "Cancel" })));
    await waitFor(() => expect(document.querySelector('input[name="task_tags"]')).toBeNull());

    closeTaskDialog();
    await waitFor(() => expect(document.querySelector('[role="dialog"][data-task]')).toBeNull());
    await waitFor(() => expect(body.scrollTop).toBe(180));
    await waitFor(() =>
      expect(document.activeElement).toBe(view.container.querySelector('[data-task="t1"]')),
    );
  });

  it("returns focus to the list when the Task moved into the folded Canceled section", async () => {
    fake.space.boards = [boardFixture()];
    fake.space.groupMessages = [
      messageFixture("m1", "Prep launch"),
      messageFixture("m2", "Keep me visible"),
    ];
    fake.space.groupThreads = fake.space.groupMessages.map(threadFixture);
    fake.space.tasks = [taskFixture("t1", "m1", "ready"), taskFixture("t2", "m2", "ready")];
    const { view } = mountBoardView();
    await waitFor(() =>
      expect(view.container.querySelectorAll("button[data-task]")).toHaveLength(2),
    );

    flush(() =>
      fireEvent.click(view.container.querySelector<HTMLButtonElement>('[data-task="t1"]')!),
    );
    await waitFor(() => expect(getTaskDialog()).toBeTruthy());
    flush(() =>
      fireEvent.click(within(getTaskDialog()).getByRole("button", { name: /More actions/ })),
    );
    const cancel = await waitFor(
      () => document.querySelector<HTMLButtonElement>('[data-task-action="cancel"]')!,
    );
    flush(() => fireEvent.click(cancel));
    const confirm = await waitFor(() => getTaskDialog().querySelector("fieldset")!);
    flush(() => fireEvent.click(within(confirm).getByRole("button", { name: "Cancel Task" })));
    await waitFor(() => expect(fake.space.taskCancels).toContain("t1"));

    closeTaskDialog();
    await waitFor(() => expect(document.querySelector('[role="dialog"][data-task]')).toBeNull());
    const canceled = await waitFor(() => {
      const found = view.container.querySelector<HTMLDetailsElement>("details");
      if (!found) throw new Error("no canceled details");
      return found;
    });
    expect(canceled.open).toBe(false);
    await waitFor(() =>
      expect(document.activeElement).toBe(view.getByRole("tabpanel").firstElementChild),
    );
  });

  it("closes the Thread at once without asking for the Task list again", async () => {
    fake.space.boards = [boardFixture()];
    fake.space.groupMessages = [messageFixture("m1", "Prep launch")];
    fake.space.groupThreads = fake.space.groupMessages.map(threadFixture);
    fake.space.tasks = [taskFixture("t1", "m1", "ready")];
    const { view } = mountBoardView();
    await waitFor(() =>
      expect(view.container.querySelectorAll("button[data-task]")).toHaveLength(1),
    );

    flush(() =>
      fireEvent.click(view.container.querySelector<HTMLButtonElement>('[data-task="t1"]')!),
    );
    await waitFor(() =>
      expect(getTaskDialog().querySelector('textarea[name="task_reply"]')).toBeTruthy(),
    );
    const lists = fake.space.asked.filter((name) => name === "task_list").length;

    closeTaskDialog();
    await waitFor(() => expect(document.querySelector('[role="dialog"][data-task]')).toBeNull());
    await drain();
    expect(fake.space.asked.filter((name) => name === "task_list")).toHaveLength(lists);
  });

  it("lays the lanes out by the Board's content width, not the window", async () => {
    mobile();
    let width = 880;
    const originalRect = HTMLElement.prototype.getBoundingClientRect;
    HTMLElement.prototype.getBoundingClientRect = function () {
      const rect = originalRect.call(this);
      if (this.classList?.contains("board-lanes")) return { ...rect, width } as DOMRect;
      return rect;
    };
    try {
      fake.space.boards = [boardFixture()];
      fake.space.groupMessages = [
        messageFixture("m1", "Prep launch"),
        messageFixture("m2", "Wait on budget"),
      ];
      fake.space.groupThreads = fake.space.groupMessages.map(threadFixture);
      fake.space.tasks = [taskFixture("t1", "m1", "ready"), taskFixture("t2", "m2", "ready")];

      const wide = mountBoardView();
      await waitFor(() =>
        expect(wide.view.container.querySelectorAll("button[data-task]")).toHaveLength(2),
      );
      expect(
        [...wide.view.container.querySelectorAll("[data-lane]")].map((lane) =>
          lane.getAttribute("data-lane"),
        ),
      ).toEqual(["todo", "doing", "attention", "done"]);
      wide.view.unmount();

      width = 879;
      const narrow = mountBoardView();
      await waitFor(() =>
        expect(narrow.view.container.querySelectorAll("button[data-task]")).toHaveLength(2),
      );
      expect(
        [...narrow.view.container.querySelectorAll("[data-lane]")].map((lane) =>
          lane.getAttribute("data-lane"),
        ),
      ).toEqual(["todo"]);
    } finally {
      HTMLElement.prototype.getBoundingClientRect = originalRect;
    }
  });

  it("keeps a neutral Task title while its Thread preview is unreadable", async () => {
    fake.space.boards = [boardFixture()];
    fake.space.groupMessages = [messageFixture("m1", "Prep launch")];
    fake.space.groupThreads = [];
    fake.space.tasks = [taskFixture("t1", "m1", "ready")];
    const { view } = mountBoardView();

    const card = await waitFor(() => {
      const found = view.container.querySelector<HTMLButtonElement>('[data-task="t1"]');
      if (!found) throw new Error("no task card");
      return found;
    });
    expect(card.textContent).toContain("Untitled Task");
    expect(card.textContent).not.toContain("t1");

    flush(() => fireEvent.click(card));
    await waitFor(() =>
      expect(within(getTaskDialog()).getByRole("heading", { level: 1 }).textContent).toBe(
        "Untitled Task",
      ),
    );
  });

  it("shows only a reliable one-line attachment hint on a Task card", async () => {
    fake.space.boards = [boardFixture()];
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
    fake.space.groupMessages = [withImage, withMissing];
    fake.space.groupThreads = [imageThread, missingThread];
    fake.space.files = [
      fileOf({
        id: "f1",
        chat: "board1",
        name: "timer-artwork.png",
        media_type: "image/png",
      }),
    ];
    fake.space.tasks = [taskFixture("t1", "m1", "completed"), taskFixture("t2", "m2", "completed")];
    const { view } = mountBoardView();

    await waitFor(() =>
      expect(view.container.querySelector('[data-task="t1"]')?.textContent).toContain(
        "timer-artwork.png",
      ),
    );
    expect(view.container.querySelector('[data-task="t1"] img')).toBeNull();
    expect(view.container.querySelector('[data-task="t2"]')?.textContent).not.toContain(
      "missing-file",
    );
  });

  it("keeps same-named assignees apart in the lanes, its filter, and the Thread", async () => {
    fake.space.extraBots = [{ ...fake.space.otherBot, id: "b5", name: "Scout", chat: "h5" }];
    fake.space.boards = [boardFixture()];
    fake.space.groupMessages = [
      messageFixture("m1", "First task"),
      messageFixture("m2", "Twin task"),
    ];
    fake.space.groupThreads = fake.space.groupMessages.map(threadFixture);
    fake.space.tasks = [
      taskFixture("t1", "m1", "ready", { assignee: "b1" }),
      taskFixture("t2", "m2", "ready", { assignee: "b5" }),
    ];
    const { view } = mountBoardView();
    await waitFor(() =>
      expect(view.container.querySelectorAll("button[data-task]")).toHaveLength(2),
    );

    flush(() => fireEvent.click(view.getByRole("button", { name: "Filter" })));
    const filter = await waitFor(() => {
      const select = document.getElementById("board-task-assignee") as HTMLSelectElement | null;
      if (!select) throw new Error("no assignee filter");
      return select;
    });
    const choices = [...filter.options].filter(
      (option) => option.value === "b1" || option.value === "b5",
    );
    expect(choices).toHaveLength(2);
    const labels = choices.map((option) => option.textContent?.trim() ?? "");
    expect(labels.every((label) => label.includes("Scout"))).toBe(true);
    expect(new Set(labels).size).toBe(2);
    const labelOf = new Map(
      choices.map((option) => [option.value, option.textContent?.trim() ?? ""]),
    );

    expect(view.container.querySelector('[data-task="t1"]')?.textContent).toContain(
      labelOf.get("b1")!,
    );
    expect(view.container.querySelector('[data-task="t2"]')?.textContent).toContain(
      labelOf.get("b5")!,
    );

    flush(() => fireEvent.change(filter, { target: { value: "b5" } }));
    await waitFor(() =>
      expect(view.container.querySelectorAll("button[data-task]")).toHaveLength(1),
    );
    expect(view.container.querySelector('[data-task="t2"]')?.textContent).toContain("Twin task");

    flush(() =>
      fireEvent.click(view.container.querySelector<HTMLButtonElement>('[data-task="t2"]')!),
    );
    await waitFor(() => expect(getTaskDialog().textContent).toContain(labelOf.get("b5")!));
  });

  it("keeps a Canvas draft when a newer revision wins and reloads cleanly", async () => {
    fake.space.boards = [boardFixture()];
    fake.space.boardCanvases = {
      board1: {
        revision: 3,
        content: "# Old plan",
        updated_at: "2026-01-01T08:00:00.000Z",
        updated_by: { kind: "user", id: "u1" },
      },
    };
    const { view } = mountBoardView();
    const canvasTab = await waitFor(() => view.getByRole("tab", { name: "Canvas" }));
    flush(() => fireEvent.click(canvasTab));
    await waitFor(() =>
      expect(view.getByRole("region", { name: "Canvas" }).textContent).toContain("Old plan"),
    );

    flush(() => fireEvent.click(view.getByRole("button", { name: "Edit" })));
    const editor = view.getByRole<HTMLTextAreaElement>("textbox");
    flush(() => fireEvent.input(editor, { target: { value: "# My plan" } }));
    fake.space.boardCanvases.board1 = {
      ...fake.space.boardCanvases.board1!,
      revision: 4,
      content: "# Their plan",
    };
    flush(() => fireEvent.click(view.getByRole("button", { name: "Save" })));
    const alert = await waitFor(() => view.getByRole("alert"));
    expect(alert.textContent).toContain("Someone saved a newer revision first");
    expect(alert.textContent).toContain("4");
    expect(editor.value).toBe("# My plan");

    flush(() => fireEvent.click(view.getByRole("button", { name: "Reload" })));
    await waitFor(() =>
      expect(view.getByRole("region", { name: "Canvas" }).textContent).toContain("Their plan"),
    );
    expect(view.queryByRole("textbox")).toBeNull();
  });

  it("starts a blank Board Canvas on revision zero", async () => {
    fake.space.boards = [boardFixture()];
    const { view } = mountBoardView();
    const canvasTab = await waitFor(() => view.getByRole("tab", { name: "Canvas" }));
    flush(() => fireEvent.click(canvasTab));
    await waitFor(() => expect(view.getByRole("button", { name: "Edit" })).toBeTruthy());

    flush(() => fireEvent.click(view.getByRole("button", { name: "Edit" })));
    const editor = view.getByRole<HTMLTextAreaElement>("textbox");
    flush(() => fireEvent.input(editor, { target: { value: "# Spec\nFirst revision" } }));
    flush(() => fireEvent.click(view.getByRole("button", { name: "Save" })));
    await waitFor(() => expect(fake.space.boardCanvases.board1?.revision).toBe(1));
    await waitFor(() =>
      expect(view.getByRole("region", { name: "Canvas" }).textContent).toContain("First revision"),
    );
  });

  it("lets a Post member edit the Canvas without offering Share", async () => {
    fake.space.boards = [
      boardFixture({
        owner: "u2",
        members: [{ member: { kind: "user", id: "u1" }, role: "post" }],
      }),
    ];
    fake.space.boardCanvases = {
      board1: {
        revision: 1,
        content: "# Draft",
        updated_at: "2026-01-01T08:00:00.000Z",
        updated_by: { kind: "user", id: "u2" },
      },
    };
    const { view } = mountBoardView();
    const canvasTab = await waitFor(() => view.getByRole("tab", { name: "Canvas" }));
    expect(view.queryByRole("button", { name: "Share" })).toBeNull();

    flush(() => fireEvent.click(canvasTab));
    await waitFor(() => expect(view.getByRole("button", { name: "Edit" })).toBeTruthy());
    flush(() => fireEvent.click(view.getByRole("button", { name: "Edit" })));
    flush(() =>
      fireEvent.input(view.getByRole<HTMLTextAreaElement>("textbox"), {
        target: { value: "# Published" },
      }),
    );
    flush(() => fireEvent.click(view.getByRole("button", { name: "Save" })));
    await waitFor(() => expect(fake.space.boardCanvases.board1?.content).toBe("# Published"));
    await waitFor(() =>
      expect(view.getByRole("region", { name: "Canvas" }).textContent).toContain("Published"),
    );
  });

  it("archives into a read-only Board and restores it", async () => {
    fake.space.boards = [boardFixture()];
    fake.space.groupMessages = [messageFixture("m1", "Prep launch")];
    fake.space.groupThreads = fake.space.groupMessages.map(threadFixture);
    fake.space.tasks = [taskFixture("t1", "m1", "ready")];
    const { view } = mountBoardView();
    await waitFor(() => expect(view.getByRole("button", { name: "New Task" })).toBeTruthy());

    // Canceling the archive confirmation returns focus to the More trigger.
    await boardAction("Archive");
    const confirm = await waitFor(() => view.container.querySelector("fieldset")!);
    flush(() => fireEvent.click(within(confirm).getByRole("button", { name: "Cancel" })));
    await waitFor(() => expect(view.container.querySelector("fieldset")).toBeNull());
    await waitFor(() =>
      expect(document.activeElement).toBe(
        view.getByRole("button", { name: "More actions for Launch Board" }),
      ),
    );

    await boardAction("Archive");
    const confirmArchive = await waitFor(() => view.container.querySelector("fieldset")!);
    flush(() => fireEvent.click(within(confirmArchive).getByRole("button", { name: "Archive" })));
    await waitFor(() =>
      expect(fake.space.boardArchives).toEqual([{ board: "board1", archived: true }]),
    );
    await waitFor(() => expect(view.getByRole("status").textContent).toContain("archived"));
    expect(view.queryByRole("button", { name: "New Task" })).toBeNull();

    flush(() => fireEvent.click(view.getByRole("tab", { name: "Canvas" })));
    const canvasRegion = await waitFor(() => view.getByRole("region", { name: "Canvas" }));
    expect(canvasRegion.textContent).toContain("read-only");
    expect(within(canvasRegion).queryByRole("button", { name: "Edit" })).toBeNull();

    flush(() => fireEvent.click(view.getByRole("tab", { name: "Library" })));
    await waitFor(() => expect(view.getByRole("region", { name: "Library" })).toBeTruthy());
    expect(view.container.querySelector('input[type="file"]')).toBeNull();

    await boardAction("Restore");
    await waitFor(() =>
      expect(fake.space.boardArchives.at(-1)).toEqual({ board: "board1", archived: false }),
    );
    await waitFor(() => expect(view.queryByRole("status")).toBeNull());
    flush(() => fireEvent.click(view.getByRole("tab", { name: "Tasks" })));
    await waitFor(() => expect(view.getByRole("button", { name: "New Task" })).toBeTruthy());
  });

  it("keeps a Board read error on screen and recovers on Retry", async () => {
    fake.space.boards = [boardFixture()];
    fake.space.refuse.board_show = new ProtocolError("not_found", "no such Board");
    const { view } = mountBoardView();

    await waitFor(() =>
      expect(view.container.textContent).toContain("This Board is not available to you."),
    );
    expect(view.queryByRole("tablist")).toBeNull();
    expect(view.getByRole("button", { name: "Try again" })).toBeTruthy();
    expect(view.getByRole("button", { name: "All Boards" })).toBeTruthy();

    fake.space.refuse.board_show = undefined;
    flush(() => fireEvent.click(view.getByRole("button", { name: "Try again" })));
    await waitFor(() =>
      expect(view.container.querySelector("[data-board-scope-trigger]")?.textContent).toContain(
        "Launch Board",
      ),
    );
  });

  it("clears an armed delete when the reader opens another Board", async () => {
    fake.space.boards = [boardFixture(), boardFixture({ board: "board2", name: "Second Board" })];
    const { view, setBoardId } = mountBoardView();
    await waitFor(() =>
      expect(view.container.querySelector("[data-board-scope-trigger]")?.textContent).toContain(
        "Launch Board",
      ),
    );

    await boardAction("Delete Board");
    await waitFor(() => expect(view.container.querySelector("fieldset")).toBeTruthy());

    flush(() => setBoardId("board2"));
    await waitFor(() =>
      expect(view.container.querySelector("[data-board-scope-trigger]")?.textContent).toContain(
        "Second Board",
      ),
    );
    expect(view.container.querySelector("fieldset")).toBeNull();
  });

  it("shows a personal Board request on the Task, opens it directly from More, and restores focus on close", async () => {
    desktop();
    fake.space.boards = [boardFixture()];
    fake.space.groupMessages = [messageFixture("m1", "Prep launch")];
    fake.space.groupThreads = fake.space.groupMessages.map(threadFixture);
    fake.space.tasks = [taskFixture("t1", "m1", "blocked", { active_run: "r1" })];
    const question = questionFixture();
    fake.space.questions = [question];
    const { view } = mountBoardView({ attention: [questionAttention(question)] });

    const card = await waitFor(() => {
      const found = view.container.querySelector<HTMLButtonElement>('[data-task="t1"]');
      if (!found) throw new Error("no task card");
      return found;
    });
    expect(card.textContent).toContain("Which environment?");
    expect(view.queryByRole("button", { name: "Mute notifications" })).toBeNull();

    const menu = await openBoardMore();
    const request = within(menu).getByRole("menuitem", { name: "1 waiting on you" });
    flush(() => fireEvent.click(request));
    await waitFor(() =>
      expect(within(getTaskDialog()).getByRole("heading", { level: 1 }).textContent).toBe(
        "Prep launch",
      ),
    );
    expect(view.container.querySelector("[data-board-scope-trigger]")).toBeTruthy();

    closeTaskDialog();
    await waitFor(() => expect(document.querySelector('[role="dialog"][data-task]')).toBeNull());
    await waitFor(() => expect(document.activeElement).toBe(card));
  });

  it("keeps the sparse To start layout tied to the whole Board, not a filter", async () => {
    fake.space.boards = [boardFixture()];
    fake.space.groupMessages = [
      messageFixture("m1", "Prep launch"),
      messageFixture("m2", "Ship it"),
    ];
    fake.space.groupThreads = fake.space.groupMessages.map(threadFixture);
    fake.space.tasks = [
      taskFixture("t1", "m1", "ready", { tags: ["design"] }),
      taskFixture("t2", "m2", "completed", { tags: ["ops"] }),
    ];
    const { view } = mountBoardView();
    await waitFor(() =>
      expect(view.container.querySelectorAll("button[data-task]")).toHaveLength(2),
    );
    expect(view.container.querySelectorAll("[data-lane]")).toHaveLength(4);

    flush(() => fireEvent.click(view.getByRole("button", { name: "Filter" })));
    const panel = await waitFor(() => document.getElementById("board-task-filter-panel")!);
    flush(() => fireEvent.click(within(panel).getByRole("button", { name: "design" })));
    await waitFor(() =>
      expect(view.container.querySelectorAll("button[data-task]")).toHaveLength(1),
    );
    // All four columns remain rendered rather than collapsing into the sparse layout.
    expect(view.container.querySelectorAll("[data-lane]")).toHaveLength(4);
  });

  it("does not open a Task when its request is answered during the locator read", async () => {
    const root = messageFixture("m1", "Prep launch");
    const asked = messageFixture("m2", "Which environment?", "board1", { thread_id: "m1" });
    fake.space.boards = [boardFixture()];
    fake.space.groupMessages = [root, asked];
    fake.space.groupThreads = [threadFixture(root)];
    fake.space.tasks = [taskFixture("t1", "m1", "blocked")];
    const q1 = questionFixture({ question: "q1", message: "m2", run: "r1" });
    const q2 = questionFixture({ question: "q2", message: "m1", run: "r2" });
    fake.space.questions = [q1, q2];

    const { commands, setAttention } = mountBoardView({
      attention: [questionAttention(q1), questionAttention(q2)],
    });
    await waitFor(() => expect(document.querySelector('[data-task="t1"]')).toBeTruthy());

    const menu = await openBoardMore();
    flush(() => fireEvent.click(within(menu).getByRole("menuitem", { name: /waiting on you/i })));
    await waitFor(() => expect(document.querySelector('[data-board-request="q1"]')).toBeTruthy());

    const original = commands.command.bind(commands);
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
    vi.spyOn(commands, "command").mockImplementation((async (...args: unknown[]) => {
      const input = args[1] as { message?: string } | undefined;
      if (args[0] === "conversation_read" && input?.message === "m2") {
        readStarted();
        await gate;
        const result = await (original as (...call: unknown[]) => Promise<unknown>)(...args);
        readDone();
        return result;
      }
      return (original as (...call: unknown[]) => Promise<unknown>)(...args);
    }) as typeof commands.command);

    flush(() =>
      fireEvent.click(document.querySelector<HTMLButtonElement>('[data-board-request="q1"]')!),
    );
    await started;
    await commands.command("question_decide", {
      question: "q1",
      decision: { kind: "skipped" },
    });
    flush(() => setAttention([questionAttention(q2)]));
    await waitFor(() => expect(document.querySelector('[data-board-request="q1"]')).toBeNull());
    release();
    await done;
    await drain();
    expect(document.querySelector('[role="dialog"][data-task]')).toBeNull();
    expect(document.querySelector('[data-board-request="q2"]')).toBeTruthy();
  });

  it("falls back to the Board request queue when a waiting request has no Task", async () => {
    fake.space.boards = [boardFixture()];
    const question = questionFixture({ message: "m1", run: "r1" });
    fake.space.questions = [question];
    mountBoardView({ attention: [questionAttention(question)] });
    await waitFor(() =>
      expect(
        within(document.body).getByRole("button", { name: "More actions for Launch Board" }),
      ).toBeTruthy(),
    );

    const menu = await openBoardMore();
    const request = menu.querySelector<HTMLButtonElement>("[data-board-menu-request]")!;
    expect(request.getAttribute("aria-label")).toBe("1 waiting on you");
    flush(() => fireEvent.click(request));
    const dialog = await waitFor(() => within(document.body).getByRole("dialog"));
    expect(within(dialog).getByRole("alert").textContent).toContain("could not be located");
    expect(dialog.querySelector('[data-board-request="q1"]')).toBeTruthy();
    expect(document.querySelector('[role="dialog"][data-task]')).toBeNull();
  });

  it("opens a Board Task whose Run waits for a takeover from the More menu", async () => {
    fake.space.boards = [boardFixture()];
    fake.space.extraBots = [fake.space.otherBot];
    fake.space.groupMessages = [messageFixture("m1", "Prep launch")];
    fake.space.groupThreads = fake.space.groupMessages.map(threadFixture);
    fake.space.tasks = [taskFixture("t1", "m1", "blocked", { active_run: "r1", claimed_by: "b2" })];
    fake.space.waiting.r1 = {
      reason: "control_request",
      text: "Open the payment window",
      answer: null,
      request: "req1",
    };
    const controlAttention: AttentionEntry = {
      kind: "control_request",
      conversation: null,
      botName: "Quill",
      bot: "b2",
      conversationId: "board1",
      run: "r1",
      detail: "Open the payment window",
      wait: {
        reason: "control_request",
        text: "Open the payment window",
        answer: null,
        request: "req1",
      },
    };
    mountBoardView({ attention: [controlAttention] });
    await waitFor(() => expect(document.querySelector('[data-task="t1"]')).toBeTruthy());

    const menu = await openBoardMore();
    flush(() => fireEvent.click(within(menu).getByRole("menuitem", { name: /waiting on you/i })));
    await waitFor(() =>
      expect(within(getTaskDialog()).getByRole("heading", { level: 1 }).textContent).toBe(
        "Prep launch",
      ),
    );
  });

  it("mutually disarms Archive and Delete on desktop and consolidates actions into More on mobile", async () => {
    fake.space.boards = [boardFixture()];
    const desktopBoard = mountBoardView();
    await waitFor(() =>
      expect(
        desktopBoard.view.getByRole("button", { name: "More actions for Launch Board" }),
      ).toBeTruthy(),
    );
    expect(desktopBoard.view.queryByRole("button", { name: "Mute notifications" })).toBeNull();

    const menu = await openBoardMore();
    const notifications = menu.querySelector<HTMLButtonElement>("[data-board-menu-notifications]")!;
    expect(notifications.getAttribute("role")).toBe("menuitemcheckbox");
    expect(notifications.getAttribute("aria-checked")).toBe("true");
    expect(menu.querySelector("[data-board-menu-request]")).toBeNull();
    const items = within(menu).getAllByRole("menuitem");
    expect(items.map((item) => item.textContent?.trim())).toEqual([
      "Board settings",
      "Archive",
      "Delete Board",
    ]);
    flush(() => fireEvent.click(items[1]!));
    await waitFor(() => expect(menu.isConnected).toBe(false));
    await waitFor(() =>
      expect(desktopBoard.view.container.querySelector("fieldset")?.textContent).toContain(
        "Archive Launch Board",
      ),
    );

    // Arming Delete disarms Archive so only one confirmation is visible.
    await boardAction("Delete Board");
    await waitFor(() =>
      expect(desktopBoard.view.container.querySelector("fieldset")?.textContent).toContain(
        "Delete Launch Board",
      ),
    );
    expect(desktopBoard.view.container.querySelectorAll("fieldset")).toHaveLength(1);
    desktopBoard.view.unmount();

    // On mobile, inline Share/Settings move into the More menu.
    mobile();
    const mobileBoard = mountBoardView();
    await waitFor(() =>
      expect(
        mobileBoard.view.getByRole("button", { name: "More actions for Launch Board" }),
      ).toBeTruthy(),
    );
    expect(mobileBoard.view.queryByRole("button", { name: "Share" })).toBeNull();
    expect(mobileBoard.view.queryByRole("button", { name: "Board settings" })).toBeNull();
    const mobileMenu = await openBoardMore();
    expect(mobileMenu.querySelector("[data-board-menu-notifications]")?.getAttribute("role")).toBe(
      "menuitemcheckbox",
    );
    expect(
      within(mobileMenu)
        .getAllByRole("menuitem")
        .map((item) => item.textContent?.trim()),
    ).toEqual(["Share", "Board settings", "Archive", "Delete Board"]);
  });

  it("keeps the Board notification switch focused and requests available after a refused write", async () => {
    fake.space.boards = [boardFixture()];
    fake.space.groupMessages = [messageFixture("m1", "Prep launch")];
    fake.space.groupThreads = fake.space.groupMessages.map(threadFixture);
    fake.space.tasks = [taskFixture("t1", "m1", "blocked", { active_run: "r1" })];
    const question = questionFixture();
    fake.space.questions = [question];
    const { view } = mountBoardView({ attention: [questionAttention(question)] });

    const canvasTab = await waitFor(() => view.getByRole("tab", { name: "Canvas" }));
    flush(() => fireEvent.click(canvasTab));
    const menu = await openBoardMore();
    const toggle = within(menu).getByRole("menuitemcheckbox", { name: "Board notifications" });
    expect(toggle.getAttribute("aria-checked")).toBe("true");
    toggle.focus();

    const release = fake.space.holdCommand("notification_mute");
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
    expect(fake.space.notificationMutes).toEqual([
      { scope: { kind: "board", board: "board1" }, muted: true },
    ]);

    fake.space.refuse.notification_mute = new Error("the Space said no");
    flush(() => fireEvent.click(toggle));
    await waitFor(() =>
      expect(view.getByRole("alert").textContent).toBe(
        "The notification setting could not be changed.",
      ),
    );
    await waitFor(() => expect(toggle.getAttribute("aria-checked")).toBe("false"));
    expect(toggle.getAttribute("aria-disabled")).toBeNull();
    expect(document.activeElement).toBe(toggle);

    const request = within(menu).getByRole("menuitem", { name: "1 waiting on you" });
    flush(() => fireEvent.click(request));
    await waitFor(() => expect(getTaskDialog()).toBeTruthy());
    closeTaskDialog();
    await waitFor(() =>
      expect(document.activeElement).toBe(
        view.getByRole("button", { name: "More actions for Launch Board" }),
      ),
    );
    expect(canvasTab.getAttribute("aria-selected")).toBe("true");
  });

  it("navigates BoardView tabs by keyboard", async () => {
    fake.space.boards = [boardFixture()];
    const { view } = mountBoardView();

    const tablist = await waitFor(() => view.getByRole("tablist"));
    expect(document.getElementById("board-tab-tasks")?.getAttribute("aria-selected")).toBe("true");
    flush(() => fireEvent.keyDown(tablist, { key: "ArrowRight" }));
    await waitFor(() =>
      expect(document.getElementById("board-tab-canvas")?.getAttribute("aria-selected")).toBe(
        "true",
      ),
    );
    flush(() => fireEvent.keyDown(tablist, { key: "End" }));
    await waitFor(() =>
      expect(document.getElementById("board-tab-library")?.getAttribute("aria-selected")).toBe(
        "true",
      ),
    );
    flush(() => fireEvent.keyDown(tablist, { key: "Home" }));
    await waitFor(() =>
      expect(document.getElementById("board-tab-tasks")?.getAttribute("aria-selected")).toBe(
        "true",
      ),
    );
  });

  it("shows the filter scope note for a related Task outside the Board's filter and keeps the filter on close", async () => {
    fake.space.boards = [boardFixture()];
    fake.space.groupMessages = [
      messageFixture("m1", "Prep launch"),
      messageFixture("m2", "Activity task"),
    ];
    fake.space.groupThreads = fake.space.groupMessages.map(threadFixture);
    fake.space.tasks = [
      taskFixture("t1", "m1", "waiting", { tags: ["design"], needs: ["t2"] }),
      taskFixture("t2", "m2", "ready", { tags: ["other"] }),
    ];
    const { view } = mountBoardView();
    await waitFor(() =>
      expect(view.container.querySelectorAll("button[data-task]")).toHaveLength(2),
    );

    flush(() => fireEvent.click(view.getByRole("button", { name: "Filter" })));
    const panel = await waitFor(() => document.getElementById("board-task-filter-panel")!);
    flush(() => fireEvent.click(within(panel).getByRole("button", { name: "design" })));
    await waitFor(() =>
      expect(view.container.querySelectorAll("button[data-task]")).toHaveLength(1),
    );

    flush(() =>
      fireEvent.click(view.container.querySelector<HTMLButtonElement>('[data-task="t1"]')!),
    );
    await waitFor(() =>
      expect(within(getTaskDialog()).getByRole("heading", { level: 1 }).textContent).toBe(
        "Prep launch",
      ),
    );
    expect(document.querySelector('[data-outside-filter="true"]')).toBeNull();

    // Follow prerequisite hidden by the active filter -> scope note appears.
    const prereqLink = await waitFor(() => {
      const found = document.querySelector<HTMLButtonElement>('[data-task-id="t2"]');
      if (!found) throw new Error("no prerequisite link");
      return found;
    });
    flush(() => fireEvent.click(prereqLink));
    await waitFor(() =>
      expect(within(getTaskDialog()).getByRole("heading", { level: 1 }).textContent).toBe(
        "Activity task",
      ),
    );
    const note = await waitFor(() => {
      const found = document.querySelector<HTMLElement>('[data-outside-filter="true"]');
      if (!found) throw new Error("no outside-filter note");
      return found;
    });
    expect(note.getAttribute("role")).toBe("note");
    expect(note.textContent).toContain("This task isn't in the current filter results");

    // Internal Back returns to the in-filter Task and clears the note.
    flush(() => fireEvent.click(within(getTaskDialog()).getByRole("button", { name: /Back/ })));
    await waitFor(() =>
      expect(within(getTaskDialog()).getByRole("heading", { level: 1 }).textContent).toBe(
        "Prep launch",
      ),
    );
    await waitFor(() => expect(document.querySelector('[data-outside-filter="true"]')).toBeNull());

    // Closing returns to the still-filtered Board and focuses the original card.
    closeTaskDialog();
    await waitFor(() => expect(document.querySelector('[role="dialog"][data-task]')).toBeNull());
    expect(view.getByRole("button", { name: "Filtered" })).toBeTruthy();
    expect(view.container.querySelectorAll("button[data-task]")).toHaveLength(1);
    await waitFor(() =>
      expect(document.activeElement).toBe(view.container.querySelector('[data-task="t1"]')),
    );
  });

  it("rehydrates a cached Board at once and merges its silent refresh", async () => {
    const cache = createBoardDetailCache();
    const withImage = messageFixture("m1", "Prep launch");
    const imageThread = threadFixture(withImage);
    imageThread.thread.preview = "Prep launch";
    imageThread.thread.reply_count = 3;
    imageThread.thread.latest = {
      author: withImage.author,
      preview: "Attached the timer artwork",
      card: null,
      file: "f1",
      at: withImage.at,
      seq: withImage.seq,
    };
    const secondMessage = messageFixture("m2", "Second task", "board2");
    fake.space.boards = [boardFixture(), boardFixture({ board: "board2", name: "Second Board" })];
    fake.space.groupMessages = [withImage, secondMessage];
    fake.space.groupThreads = [imageThread, threadFixture(secondMessage)];
    fake.space.files = [
      fileOf({
        id: "f1",
        chat: "board1",
        name: "timer-artwork.png",
        media_type: "image/png",
      }),
    ];
    fake.space.tasks = [
      taskFixture("t1", "m1", "draft"),
      taskFixture("t2", "m2", "ready", { group: "board2" }),
    ];
    const { view, setBoardId } = mountBoardView({ boardId: "board1", detailCache: cache });
    await waitFor(() =>
      expect(view.container.querySelector('[data-task="t1"]')?.textContent).toContain(
        "Draft · 3 replies",
      ),
    );
    await waitFor(() => {
      const cached = cache.get("board1");
      expect(cached?.titles.m1).toBe("Prep launch");
      expect(cached?.replyCounts.m1).toBe(3);
      expect(cached?.files.f1?.name).toBe("timer-artwork.png");
    });

    flush(() => setBoardId("board2"));
    await waitFor(() =>
      expect(view.container.querySelector('[data-task="t2"]')?.textContent).toContain(
        "Second task",
      ),
    );
    await waitFor(() => expect(cache.get("board2")).toBeDefined());

    const releaseBoard = fake.space.holdCommand("board_show");
    const releaseTasks = fake.space.holdCommand("task_list");
    try {
      flush(() => setBoardId("board1"));
      expect(view.container.querySelector("[data-board-scope-trigger]")?.textContent).toContain(
        "Launch Board",
      );
      const card = view.container.querySelector<HTMLElement>('[data-task="t1"]');
      expect(card?.textContent).toContain("Prep launch");
      expect(card?.textContent).toContain("timer-artwork.png");
      expect(card?.textContent).toContain("Draft · 3 replies");
      expect(view.queryByText("Loading…")).toBeNull();

      const updatedThread = threadFixture(withImage);
      updatedThread.thread.preview = "Updated launch";
      updatedThread.thread.reply_count = 5;
      updatedThread.thread.latest = imageThread.thread.latest;
      fake.space.groupThreads = [updatedThread, threadFixture(secondMessage)];
      releaseBoard();
      releaseTasks();
      await waitFor(() =>
        expect(view.container.querySelector('[data-task="t1"]')?.textContent).toContain(
          "Updated launch",
        ),
      );
      await waitFor(() =>
        expect(view.container.querySelector('[data-task="t1"]')?.textContent).toContain(
          "Draft · 5 replies",
        ),
      );
      expect(cache.get("board1")?.titles.m1).toBe("Updated launch");
    } finally {
      releaseBoard();
      releaseTasks();
    }
  });

  it("seeds a cold Board from the store and keeps loading when no seed exists", async () => {
    const cache = createBoardDetailCache();
    fake.space.boards = [boardFixture()];
    fake.space.groupMessages = [messageFixture("m1", "Prep launch")];
    fake.space.groupThreads = fake.space.groupMessages.map(threadFixture);
    fake.space.tasks = [taskFixture("t1", "m1", "ready")];
    const releaseBoard = fake.space.holdCommand("board_show");
    const releaseTasks = fake.space.holdCommand("task_list");
    try {
      const { view } = mountBoardView({
        detailCache: cache,
        storeTasks: () => fake.space.tasks,
        storeTasksLoaded: () => true,
      });
      expect(view.container.querySelector("[data-board-scope-trigger]")?.textContent).toContain(
        "Launch Board",
      );
      expect(view.container.querySelector('[data-task="t1"]')).toBeTruthy();
      expect(view.queryByText("Loading…")).toBeNull();

      releaseBoard();
      releaseTasks();
      await waitFor(() =>
        expect(view.container.querySelector('[data-task="t1"]')?.textContent).toContain(
          "Prep launch",
        ),
      );
      await waitFor(() => expect(cache.get("board1")).toBeDefined());
    } finally {
      releaseBoard();
      releaseTasks();
    }
  });

  it("keeps the loading state for a cold Board without seed metadata", async () => {
    fake.space.boards = [];
    const releaseBoard = fake.space.holdCommand("board_show");
    try {
      const { view } = mountBoardView({
        detailCache: createBoardDetailCache(),
        storeTasks: () => [],
        storeTasksLoaded: () => true,
      });
      expect(view.getByText("Loading…")).toBeTruthy();
      releaseBoard();
      await waitFor(() =>
        expect(view.container.textContent).toContain("This Board is not available to you."),
      );
    } finally {
      releaseBoard();
    }
  });

  it("evicts a Board on access loss and blocks a late read from writing back", async () => {
    const cache = createBoardDetailCache();
    fake.space.boards = [boardFixture()];
    fake.space.groupMessages = [messageFixture("m1", "Prep launch")];
    fake.space.groupThreads = fake.space.groupMessages.map(threadFixture);
    fake.space.tasks = [taskFixture("t1", "m1", "ready")];
    const first = mountBoardView({ detailCache: cache });
    await waitFor(() => expect(cache.get("board1")).toBeDefined());

    fake.space.refuse.board_show = new ProtocolError("not_found", "no such Board");
    first.bumpEvents();
    await waitFor(() =>
      expect(first.view.container.textContent).toContain("This Board is not available to you."),
    );
    expect(cache.get("board1")).toBeUndefined();
    first.view.unmount();

    delete fake.space.refuse.board_show;
    const second = mountBoardView({ detailCache: cache });
    await waitFor(() => expect(cache.get("board1")).toBeDefined());
    const releaseBoard = fake.space.holdCommand("board_show");
    try {
      second.bumpEvents();
      flush();
      cache.evict("board1");
      releaseBoard();
      await drain();
      await new Promise((resolve) => setTimeout(resolve, 0));
      expect(cache.get("board1")).toBeUndefined();
    } finally {
      releaseBoard();
    }
  });

  it("keeps the newest Board when its reads answer out of order", async () => {
    const cache = createBoardDetailCache();
    fake.space.boards = [boardFixture(), boardFixture({ board: "board2", name: "Second Board" })];
    fake.space.groupMessages = [
      messageFixture("m1", "Prep launch"),
      messageFixture("m2", "Second task", "board2"),
    ];
    fake.space.groupThreads = fake.space.groupMessages.map(threadFixture);
    fake.space.tasks = [
      taskFixture("t1", "m1", "ready"),
      taskFixture("t2", "m2", "ready", { group: "board2" }),
    ];
    const { view, setBoardId } = mountBoardView({ detailCache: cache });
    await waitFor(() => expect(cache.get("board1")).toBeDefined());
    const releaseBoard = fake.space.holdCommand("board_show");
    const releaseSecondBoard = fake.space.holdCommand("board_show");
    try {
      flush(() => setBoardId("board2"));
      flush(() => setBoardId("board1"));
      expect(view.container.querySelector("[data-board-scope-trigger]")?.textContent).toContain(
        "Launch Board",
      );
      releaseSecondBoard();
      await drain();
      releaseBoard();
      await drain();
      await new Promise((resolve) => setTimeout(resolve, 0));
      expect(view.container.querySelector("[data-board-scope-trigger]")?.textContent).toContain(
        "Launch Board",
      );
      expect(view.container.querySelector('[data-task="t1"]')).toBeTruthy();
      expect(view.container.querySelector('[data-task="t2"]')).toBeNull();
    } finally {
      releaseBoard();
      releaseSecondBoard();
    }
  });

  it("evicts a cached Board when its read rejects with 403/404 after switching to another Board", async () => {
    const cache = createBoardDetailCache();
    fake.space.boards = [boardFixture(), boardFixture({ board: "board2", name: "Second Board" })];
    fake.space.groupMessages = [
      messageFixture("m1", "Prep launch"),
      messageFixture("m2", "Second task", "board2"),
    ];
    fake.space.groupThreads = fake.space.groupMessages.map(threadFixture);
    fake.space.tasks = [
      taskFixture("t1", "m1", "ready"),
      taskFixture("t2", "m2", "ready", { group: "board2" }),
    ];
    const { view, setBoardId, bumpEvents } = mountBoardView({ detailCache: cache });
    await waitFor(() => expect(cache.get("board1")).toBeDefined());

    // Start a refresh of board1, switch to board2 while it is held, then refuse board1 with 403.
    const releaseBoard1 = fake.space.holdCommand("board_show");
    try {
      bumpEvents();
      flush();
      flush(() => setBoardId("board2"));
      await waitFor(() =>
        expect(view.container.querySelector("[data-board-scope-trigger]")?.textContent).toContain(
          "Second Board",
        ),
      );
      fake.space.refuse.board_show = new ProtocolError("forbidden", "access revoked");
      releaseBoard1();
      await waitFor(() => expect(cache.get("board1")).toBeUndefined());
      expect(cache.get("board2")).toBeDefined();
    } finally {
      delete fake.space.refuse.board_show;
      releaseBoard1();
    }
  });
});
