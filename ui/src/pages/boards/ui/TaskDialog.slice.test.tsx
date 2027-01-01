// TaskDialog slice tests backed by an isolated fake Space.

import { fireEvent, render, waitFor, within } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import type {
  Approval,
  BoardView as Board,
  Commands,
  Message,
  QuestionView,
  TaskView,
  ThreadSummary,
  User,
  VaultRequest,
} from "@/shared/api";
import { createFakeSpace, pageOf } from "@/test/fakeSpace";
import { drain, stubApi, useView } from "@/test/view";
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

function setupWaitingBoard(task = taskFixture("t1", "m1", "blocked", { active_run: "r1" })) {
  fake.space.boards = [boardFixture()];
  fake.space.groupMessages = [messageFixture("m1", "Prep launch")];
  fake.space.groupThreads = fake.space.groupMessages.map(threadFixture);
  fake.space.tasks = [task];
}

function renderTaskDialog(
  options: {
    task?: TaskView;
    credentials?: VaultRequest[];
    approvalDecisions?: Record<string, { decided: boolean; lasting?: boolean }>;
    onOpenBotChat?: (bot: string) => void;
    onClose?: () => void;
  } = {},
) {
  stubApi({ space: fake.space });
  fake.serveFiles();
  const commands = fake.createCommands() as unknown as Commands;
  const task = options.task ?? fake.space.tasks[0]!;
  const [events, setEvents] = createSignal(0);
  const [credentials, setCredentials] = createSignal<VaultRequest[]>(options.credentials ?? []);
  const [decisions, setDecisions] = createSignal<
    Record<string, { decided: boolean; lasting?: boolean }>
  >(options.approvalDecisions ?? {});
  const onOpenBotChat = options.onOpenBotChat ?? vi.fn();
  const onClose = options.onClose ?? vi.fn();

  const view = render(() => (
    <TaskDialog
      target={{
        kind: "board",
        container: task.group,
        task: task.task,
        thread: task.thread,
      }}
      initialTask={task}
      initialTitle={
        fake.space.groupThreads.find((t) => t.thread.id === task.thread)?.thread.preview ?? null
      }
      account={fake.space.account}
      boards={fake.space.boards}
      groups={[]}
      users={fake.space.users as unknown as User[]}
      bots={[fake.space.bot, ...fake.space.extraBots]}
      computers={fake.space.computers}
      credentials={credentials()}
      vaultEntries={[]}
      approvalDecisions={decisions}
      commands={commands}
      events={events}
      pageEvents={0}
      onVaultChanged={() => {}}
      onOpenBotChat={onOpenBotChat}
      onOpenSource={() => {}}
      onClose={onClose}
    />
  ));

  return {
    view,
    commands,
    onOpenBotChat,
    onClose,
    bumpEvents: () => setEvents((count) => count + 1),
    setCredentials,
    setDecisions,
  };
}

function getDialog(): HTMLElement {
  const found = document.querySelector<HTMLElement>('[role="dialog"][data-task]');
  if (!found) throw new Error("no Task dialog in document");
  return found;
}

async function taskMenuAction(action: string): Promise<void> {
  const dialog = getDialog();
  const more = within(dialog).getByRole<HTMLButtonElement>("button", { name: /More actions/ });
  flush(() => fireEvent.click(more));
  const item = await waitFor(() => {
    const found = document.querySelector<HTMLButtonElement>(`[data-task-action="${action}"]`);
    if (!found) throw new Error(`no ${action} action in the Task card menu`);
    return found;
  });
  flush(() => fireEvent.click(item));
  await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeNull());
}

describe("TaskDialog slice", () => {
  it("answers a Question in the Task Thread and reflects the resumed Task", async () => {
    setupWaitingBoard();
    fake.space.questions = [questionFixture()];
    const { bumpEvents } = renderTaskDialog();

    const staging = await waitFor(() =>
      within(document.body).getByRole("button", { name: "Staging" }),
    );
    flush(() => fireEvent.click(staging));
    const questionForm = staging.closest("form")!;
    flush(() => fireEvent.click(within(questionForm).getByRole("button", { name: "Send" })));
    await waitFor(() =>
      expect(fake.space.questionDecisions).toContainEqual({
        question: "q1",
        decision: { kind: "answered", text: "Staging", option: 0 },
      }),
    );
    await waitFor(() =>
      expect(within(getDialog()).queryByRole("button", { name: "Staging" })).toBeNull(),
    );

    // The Space resumes the Run; the dialog shows the live execution word.
    fake.space.tasks = fake.space.tasks.map((task) =>
      task.task === "t1" ? { ...task, state: "claimed" as const } : task,
    );
    flush(() => bumpEvents());
    await waitFor(() => expect(getDialog().textContent).toContain("Working"));
  });

  it("opens the waiting requests before the dependency context and the work log", async () => {
    fake.space.boards = [boardFixture()];
    fake.space.groupMessages = [
      messageFixture("m0", "Prerequisite work"),
      messageFixture("m1", "Main work"),
      messageFixture("m2", "Following work"),
    ];
    fake.space.groupThreads = fake.space.groupMessages.map(threadFixture);
    fake.space.tasks = [
      taskFixture("t0", "m0", "completed"),
      taskFixture("t1", "m1", "blocked", { needs: ["t0"], active_run: "r1" }),
      taskFixture("t2", "m2", "waiting", { needs: ["t1"] }),
    ];
    fake.space.approvals = [approvalFixture({ thread: "m1" })];
    renderTaskDialog({ task: fake.space.tasks[1]! });

    const approval = await waitFor(() => {
      const found = document.querySelector<HTMLElement>('[data-approval="a1"]');
      if (!found) throw new Error("no Approval card");
      return found;
    });
    const depLink = await waitFor(() => {
      const found = document.querySelector<HTMLElement>('[data-task-id="t0"]');
      if (!found) throw new Error("no prerequisite link");
      return found;
    });
    const logHeading = await waitFor(() => within(getDialog()).getByText("Work log"));

    expect(approval.compareDocumentPosition(depLink) & Node.DOCUMENT_POSITION_FOLLOWING).toBe(
      Node.DOCUMENT_POSITION_FOLLOWING,
    );
    expect(depLink.compareDocumentPosition(logHeading) & Node.DOCUMENT_POSITION_FOLLOWING).toBe(
      Node.DOCUMENT_POSITION_FOLLOWING,
    );
    expect(depLink.textContent).toContain("Prerequisite work");
    expect(depLink.textContent).toContain("Completed");
    expect(document.querySelector('[data-task-id="t2"]')?.textContent).toContain("Following work");
  });

  it("allows and denies an Approval in the Task Thread", async () => {
    setupWaitingBoard();
    fake.space.approvals = [
      approvalFixture({ approval: "a1" }),
      approvalFixture({ approval: "a2", action: "act2", reason: "rule", rule: "rule1" }),
    ];
    renderTaskDialog();

    await waitFor(() => expect(document.querySelectorAll("[data-approval]")).toHaveLength(1));
    expect(within(getDialog()).getByText("1 of 2")).toBeTruthy();

    flush(() => fireEvent.click(within(getDialog()).getByRole("button", { name: "Allow once" })));
    await waitFor(() =>
      expect(fake.space.decisions).toContainEqual({ approval: "a1", allow: true, lasting: false }),
    );
    await waitFor(() =>
      expect(document.querySelector('[data-approval="a1"]')?.textContent).toContain("Allowed once"),
    );
    await waitFor(() => expect(document.querySelector('[data-approval="a2"]')).toBeTruthy());
    expect(document.querySelectorAll("[data-approval]")).toHaveLength(2);

    await drain();
    flush(() => fireEvent.click(within(getDialog()).getByRole("button", { name: "Deny" })));
    await waitFor(() =>
      expect(fake.space.decisions).toContainEqual({
        approval: "a2",
        allow: false,
        lasting: false,
      }),
    );
    await waitFor(() =>
      expect(document.querySelector('[data-approval="a2"]')?.textContent).toContain(
        "Action denied",
      ),
    );
    expect(within(getDialog()).queryByRole("button", { name: "Allow once" })).toBeNull();
    expect(within(getDialog()).queryByRole("button", { name: "Deny" })).toBeNull();
  });

  it("offers a solo Board the lasting answer and sends it", async () => {
    setupWaitingBoard();
    // Only the owner is human on this Board; its Bot does not make it shared.
    fake.space.boards = [
      boardFixture({
        members: [
          { member: { kind: "user", id: "u1" }, role: "manage" },
          { member: { kind: "bot", id: "b2" }, added_by: "u1", role: "post" },
        ],
      }),
    ];
    fake.space.approvals = [
      approvalFixture({
        lasting_scope: { local_computer: { computer: "c1" } },
      }),
    ];
    renderTaskDialog();

    const allowAll = await waitFor(() =>
      within(getDialog()).getByRole("button", { name: "Allow all my Bots" }),
    );
    flush(() => fireEvent.click(allowAll));
    await waitFor(() =>
      expect(fake.space.decisions).toContainEqual({ approval: "a1", allow: true, lasting: true }),
    );
    await waitFor(() =>
      expect(document.querySelector('[data-approval="a1"]')?.textContent).toContain(
        "Allowed · all your Bots can use this computer",
      ),
    );
  });

  it("keeps a shared Board's answer one-time", async () => {
    setupWaitingBoard();
    fake.space.approvals = [
      approvalFixture({
        lasting_scope: { local_computer: { computer: "c1" } },
      }),
    ];
    renderTaskDialog();

    const allowOnce = await waitFor(() =>
      within(getDialog()).getByRole("button", { name: "Allow once" }),
    );
    expect(within(getDialog()).queryByRole("button", { name: "Allow all my Bots" })).toBeNull();
    flush(() => fireEvent.click(allowOnce));
    await waitFor(() =>
      expect(fake.space.decisions).toContainEqual({ approval: "a1", allow: true, lasting: false }),
    );
    await waitFor(() =>
      expect(document.querySelector('[data-approval="a1"]')?.textContent).toContain("Allowed once"),
    );
  });

  it("lets the machine owner allow every Bot from a shared Board", async () => {
    setupWaitingBoard();
    fake.space.approvals = [
      approvalFixture({
        computer: "p9",
        lasting_scope: { local_computer: { computer: "p9" } },
      }),
    ];
    renderTaskDialog();

    const allowLaptop = await waitFor(() =>
      within(getDialog()).getByRole("button", { name: "Allow all Bots on Laptop" }),
    );
    flush(() => fireEvent.click(allowLaptop));
    await waitFor(() =>
      expect(fake.space.decisions).toContainEqual({ approval: "a1", allow: true, lasting: true }),
    );
    await waitFor(() =>
      expect(document.querySelector('[data-approval="a1"]')?.textContent).toContain(
        "Allowed · all your Bots can use Laptop",
      ),
    );
  });

  it("keeps a Board Task's Approval Card and shows another client's answer", async () => {
    setupWaitingBoard();
    fake.space.approvals = [
      approvalFixture({
        approval: "a1",
        lasting_scope: { local_computer: { computer: "c1" } },
      }),
      approvalFixture({ approval: "a2", action: "act2", reason: "rule", rule: "rule1" }),
    ];
    const { setDecisions, bumpEvents } = renderTaskDialog();
    await waitFor(() => expect(document.querySelectorAll("[data-approval]")).toHaveLength(1));

    // Another client answers both; the Space's waiting list drops them and live
    // decisions carry the outcomes.
    fake.space.approvals = [];
    flush(() => {
      setDecisions({
        a1: { decided: true, lasting: true },
        a2: { decided: false, lasting: false },
      });
      bumpEvents();
    });

    await waitFor(() =>
      expect(document.querySelector('[data-approval="a1"]')?.textContent).toContain(
        "Allowed · all your Bots can use this computer",
      ),
    );
    expect(document.querySelector('[data-approval="a2"]')?.textContent).toContain("Action denied");
    expect(document.querySelectorAll("[data-approval]")).toHaveLength(2);
    expect(within(getDialog()).queryByRole("button", { name: "Allow once" })).toBeNull();
    expect(within(getDialog()).queryByRole("button", { name: "Deny" })).toBeNull();
  });

  it("declines a Credential request in the Task Thread", async () => {
    setupWaitingBoard();
    const { setCredentials } = renderTaskDialog();

    flush(() =>
      setCredentials([
        {
          request: "vr1",
          run: "r1",
          chat: "board1",
          bot: "b2",
          kind: "secret",
          name: "API_KEY",
          label: "API key",
          purpose: "Call the API",
          saved: false,
          declined: false,
        } satisfies VaultRequest,
      ]),
    );

    const openBtn = await waitFor(() =>
      within(getDialog()).getByRole("button", { name: "Open API key" }),
    );
    flush(() => fireEvent.click(openBtn));
    const decline = await waitFor(() =>
      within(document.body).getByRole("button", { name: "Decline" }),
    );
    flush(() => fireEvent.click(decline));
    await waitFor(() => expect(fake.space.vaultDeclines).toContain("vr1"));
  });

  it("answers a Control request with Not now in the Task Thread", async () => {
    setupWaitingBoard(taskFixture("t1", "m1", "blocked", { active_run: "r1" }));
    fake.space.bot.computer = "p5";
    fake.space.runs.r1 = { status: "waiting" };
    fake.space.waiting.r1 = {
      reason: "control_request",
      text: "Open the payment window",
      answer: null,
      request: "req1",
    };
    renderTaskDialog();

    const takeControl = await waitFor(() =>
      within(getDialog()).getByRole<HTMLButtonElement>("button", { name: "Take control" }),
    );
    expect(takeControl.disabled).toBe(false);
    flush(() => fireEvent.click(within(getDialog()).getByRole("button", { name: "Not now" })));
    await waitFor(() =>
      expect(fake.space.takeovers).toEqual([{ run: "r1", request: "req1", take_control: false }]),
    );
    await waitFor(() =>
      expect(within(getDialog()).queryByRole("button", { name: "Not now" })).toBeNull(),
    );
  });

  it("resumes Local assistance in the Task Thread without opening a Screen", async () => {
    setupWaitingBoard(taskFixture("t1", "m1", "blocked", { active_run: "r1" }));
    fake.space.runs.r1 = { status: "waiting" };
    fake.space.waiting.r1 = {
      reason: "control_request",
      text: "Sign in to Notes, then tell me.",
      answer: null,
      request: "req1",
    };
    fake.space.controlRequestReply = {
      status: "declined",
      run_status: "running",
      waiting: null,
    };
    renderTaskDialog();

    const handled = await waitFor(() =>
      within(getDialog()).getByRole("button", { name: "I've handled it, continue" }),
    );
    expect(getDialog().textContent).toContain("Needs your help");
    expect(getDialog().textContent).not.toContain("Use a remote client");
    flush(() => fireEvent.click(handled));
    delete fake.space.waiting.r1;
    await waitFor(() =>
      expect(fake.space.takeovers).toEqual([
        { run: "r1", request: "req1", take_control: true, handled: true },
      ]),
    );
    await waitFor(() =>
      expect(
        within(getDialog()).queryByRole("button", { name: "I've handled it, continue" }),
      ).toBeNull(),
    );
  });

  it("edits a Board Task through the shared Task form", async () => {
    setupWaitingBoard(taskFixture("t1", "m1", "ready"));
    renderTaskDialog();
    await waitFor(() => expect(getDialog()).toBeTruthy());

    await taskMenuAction("edit");
    const tagsInput = await waitFor(() => {
      const found = document.querySelector<HTMLInputElement>('input[name="task_tags"]');
      if (!found) throw new Error("no Task tags input");
      return found;
    });
    flush(() => fireEvent.input(tagsInput, { target: { value: "ops, release" } }));
    fireEvent.submit(tagsInput.closest("form")!);
    await waitFor(() =>
      expect(fake.space.taskUpdates).toContainEqual({ task: "t1", tags: ["ops", "release"] }),
    );
  });

  it("cancels a Board Task as a manager who does not own it", async () => {
    fake.space.boards = [
      boardFixture({
        owner: "u2",
        members: [{ member: { kind: "user", id: "u1" }, role: "manage" }],
      }),
    ];
    fake.space.groupMessages = [messageFixture("m1", "Prep launch")];
    fake.space.groupThreads = fake.space.groupMessages.map(threadFixture);
    fake.space.tasks = [taskFixture("t1", "m1", "ready", { owner: "u2" })];
    renderTaskDialog();
    await waitFor(() => expect(getDialog()).toBeTruthy());

    await taskMenuAction("cancel");
    expect(fake.space.taskCancels).toEqual([]);
    const confirm = await waitFor(() => {
      const fieldset = getDialog().querySelector("fieldset");
      if (!fieldset) throw new Error("no cancel confirmation");
      return fieldset;
    });
    flush(() => fireEvent.click(within(confirm).getByRole("button", { name: "Cancel Task" })));
    await waitFor(() => expect(fake.space.taskCancels).toEqual(["t1"]));
  });

  it("hides Board Task actions from an owner demoted to Read", async () => {
    fake.space.boards = [
      boardFixture({
        owner: "u2",
        members: [{ member: { kind: "user", id: "u1" }, role: "read" }],
      }),
    ];
    fake.space.groupMessages = [messageFixture("m1", "Prep launch")];
    fake.space.groupThreads = fake.space.groupMessages.map(threadFixture);
    fake.space.tasks = [taskFixture("t1", "m1", "completed", { owner: "u1" })];
    const { commands } = renderTaskDialog();

    await waitFor(() =>
      expect(within(getDialog()).getByRole("heading", { level: 1 }).textContent).toBe(
        "Prep launch",
      ),
    );
    flush(() => fireEvent.click(within(getDialog()).getByRole("button", { name: /More actions/ })));
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeTruthy());
    expect(document.querySelector('[data-task-action="edit"]')).toBeNull();
    expect(document.querySelector('[data-task-action="cancel"]')).toBeNull();
    expect(document.querySelector('[data-task-action="reopen"]')).toBeNull();
    expect(document.querySelector('[data-task-action="open-source"]')).toBeTruthy();

    await expect(commands.command("task_reopen", { task: "t1" })).rejects.toThrow(/cannot post/i);
  });

  it("stops active Task Runs, retries failed Tasks, and shows StatePill tones in the Task card", async () => {
    fake.space.extraBots = [fake.space.otherBot];
    fake.space.boards = [boardFixture()];
    fake.space.groupMessages = [
      messageFixture("m1", "Running work"),
      messageFixture("m2", "Broken work"),
      messageFixture("m3", "Blocked work"),
    ];
    fake.space.groupThreads = fake.space.groupMessages.map(threadFixture);
    fake.space.runs.r1 = { status: "running" };
    fake.space.tasks = [
      taskFixture("t1", "m1", "claimed", { active_run: "r1", claimed_by: "b2" }),
      taskFixture("t2", "m2", "failed"),
      taskFixture("t3", "m3", "blocked", { active_run: "r3", claimed_by: "b2" }),
    ];

    // Claimed Task with an active Run -> live Working word + Stop calling run_stop.
    const running = renderTaskDialog({ task: fake.space.tasks[0]! });
    const runningLive = await waitFor(() => within(getDialog()).getByText("Working"));
    expect(runningLive.closest("[data-task-live]")?.getAttribute("data-task-live")).toBe("normal");
    await taskMenuAction("stop");
    await waitFor(() => expect(fake.space.stoppedRuns).toContain("r1"));
    running.view.unmount();

    // Blocked Task -> attention pill.
    const blocked = renderTaskDialog({ task: fake.space.tasks[2]! });
    const blockedPill = await waitFor(() => within(getDialog()).getByText("Needs attention"));
    expect(blockedPill.classList.contains("state-pill--attention")).toBe(true);
    blocked.view.unmount();

    // Failed Task -> failed pill + Retry calling task_reopen.
    const failed = renderTaskDialog({ task: fake.space.tasks[1]! });
    const failedPill = await waitFor(() => within(getDialog()).getByText("Failed"));
    expect(failedPill.classList.contains("state-pill--failed")).toBe(true);
    flush(() => fireEvent.click(within(getDialog()).getByRole("button", { name: /More actions/ })));
    await waitFor(() => expect(document.querySelector('[data-task-action="retry"]')).toBeTruthy());
    expect(document.querySelector('[data-task-action="cancel"]')).toBeTruthy();
    flush(() =>
      fireEvent.click(document.querySelector<HTMLButtonElement>('[data-task-action="retry"]')!),
    );
    await waitFor(() => expect(fake.space.taskReopens).toContain("t2"));
    failed.view.unmount();
  });

  it("renders PageCard and answered QuestionCard without leaking IDs and guards stale approval answers", async () => {
    const page = pageOf({ id: "pg1", title: "Release Brief", current_version: 2 });
    fake.space.pages = [page];
    fake.space.boards = [boardFixture()];
    fake.space.groupMessages = [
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
    fake.space.groupThreads = [
      threadFixture(fake.space.groupMessages[0]!),
      threadFixture(fake.space.groupMessages[2]!),
    ];
    fake.space.tasks = [taskFixture("t1", "m1", "ready"), taskFixture("t2", "m2", "ready")];
    fake.space.questions = [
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

    const first = renderTaskDialog({ task: fake.space.tasks[0]! });
    await waitFor(() => expect(document.querySelector('[data-page="pg1"]')).toBeTruthy());
    await waitFor(() => expect(getDialog().textContent).toContain("Ship today?"));
    expect(getDialog().textContent).toContain("Yes");
    expect(getDialog().textContent).not.toContain("q-internal-secret-id");
    first.view.unmount();

    // A late approval_list answer for Task One never lands on Task Two's card.
    fake.space.approvals = [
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
    fake.space.holds.approval_list = [new Promise<void>((resolve) => (releaseStale = resolve))];

    const held = renderTaskDialog({ task: fake.space.tasks[0]! });
    await waitFor(() =>
      expect(within(getDialog()).getByRole("heading", { level: 1 }).textContent).toBe("Task One"),
    );
    held.view.unmount();

    fake.space.approvals = [];
    renderTaskDialog({ task: fake.space.tasks[1]! });
    await waitFor(() =>
      expect(within(getDialog()).getByRole("heading", { level: 1 }).textContent).toBe("Task Two"),
    );
    releaseStale();
    await drain();
    expect(document.querySelector("[data-approval]")).toBeNull();
    expect(getDialog().textContent).not.toContain("stale command");
  });
});
