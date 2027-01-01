import { fireEvent, screen, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type {
  Approval,
  BoardView,
  Bot,
  Group,
  Message,
  TaskView,
  ThreadSummary,
} from "@/shared/api";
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

function boardFixture(): BoardView {
  return {
    board: "board1",
    owner: "u1",
    name: "Launch Board",
    claimants: [],
    tags: [],
    created: "2026-01-01T00:00:00.000Z",
    standalone: true,
    members: [],
    archived: false,
  };
}

async function openAllTasks(view: View): Promise<void> {
  await waitFor(() => expect(element(view, '[data-board-row="board1"]')).toBeTruthy());
  flush(() => fireEvent.click(element(view, '[data-board-row="board1"]')));
  await waitFor(() => expect(element(view, "[data-board-scope-trigger]")).toBeTruthy());
  flush(() => fireEvent.click(element(view, "[data-board-scope-trigger]")));
  const all = await waitFor(() => {
    const found = document.querySelector<HTMLButtonElement>('[data-board-scope-item="all"]');
    if (!found) throw new Error("no All Tasks scope item");
    return found;
  });
  flush(() => fireEvent.click(all));
  await waitFor(() => expect(element(view, "[data-all-tasks]")).toBeTruthy());
}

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

function groupViewSwitchItems(view: View): (string | undefined)[] {
  return [
    ...element<HTMLFieldSetElement>(view, '[aria-label="Group view"]').querySelectorAll("button"),
  ].map((button) => button.textContent?.trim());
}

function openThreadForMessage(view: View, messageId: string): void {
  const article = element<HTMLElement>(view, `[data-message="${messageId}"]`);
  const reply = [...article.querySelectorAll<HTMLButtonElement>("button")].find((button) =>
    button.getAttribute("aria-label")?.startsWith("Reply to "),
  );
  if (!reply) throw new Error(`no Reply action on ${messageId}`);
  flush(() => fireEvent.click(reply));
}

function threadTaskBar(view: View, task: string): HTMLElement {
  const found = view.container.querySelector<HTMLElement>(`[data-thread-task="${task}"]`);
  if (!found) throw new Error(`no task bar for ${task}`);
  return found;
}

function taskBarButton(bar: HTMLElement, label: string): HTMLButtonElement {
  const found = [...bar.querySelectorAll<HTMLButtonElement>("button")].find(
    (button) => button.textContent?.trim() === label || button.getAttribute("aria-label") === label,
  );
  if (!found) throw new Error(`no ${label} button in the task bar`);
  return found;
}

function threadMore(view: View): HTMLButtonElement {
  const pane = view.container.querySelector<HTMLElement>("#thread-pane");
  if (!pane) throw new Error("no thread pane");
  const found = [...pane.querySelectorAll<HTMLButtonElement>("button")].find(
    (known) => known.getAttribute("aria-label") === "More actions",
  );
  if (!found) throw new Error("no More actions in #thread-pane");
  return found;
}

async function threadMenuAction(view: View, action: string): Promise<void> {
  flush(() => fireEvent.click(threadMore(view)));
  await waitFor(() => {
    const item = document.querySelector<HTMLButtonElement>(`[data-task-menu-action="${action}"]`);
    if (!item) throw new Error(`no task menu action ${action}`);
    return item;
  });
  flush(() =>
    fireEvent.click(
      document.querySelector<HTMLButtonElement>(`[data-task-menu-action="${action}"]`)!,
    ),
  );
  await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeNull());
}

describe("App Tasks and Boards", () => {
  it("tracks a Group root in place as an In Progress Task, reveals the Group Board tab, and transitions Draft to Ready from ThreadView", async () => {
    const root = messageFixture("m1", "Original root text");
    const view = await openGroup({ messages: [root] });
    // A chat-only Group shows Chat and Threads, never Board noise.
    expect(groupViewSwitchItems(view)).toEqual(["Chat", "Threads"]);
    expect(
      [...view.container.querySelectorAll("button")].some(
        (known) => known.textContent?.trim() === "Create Task",
      ),
    ).toBe(false);

    // 1-Click in-place tracking attaches the Group root directly as a Draft Task
    // without opening a modal, auto-assigning the sole Bot (if 1) or leaving it
    // unassigned when multiple Bots can post, opens its Thread with the pinned
    // Task bar, and reveals the Group Board switch.
    flush(() => fireEvent.click(button(view, "Track as Task")));
    await waitFor(() =>
      expect(space.taskPromotes).toEqual([
        {
          message: "m1",
          title: "Original root text",
          state: "in_progress",
          assignee: null,
          tags: [],
          needs: [],
        },
      ]),
    );
    await waitFor(() => expect(view.container.querySelector("[data-thread-task]")).toBeTruthy());
    expect(view.container.querySelectorAll(".task-card")).toHaveLength(0);
    await waitFor(() =>
      expect(view.container.querySelector('[aria-label="Group view"]')).toBeTruthy(),
    );
    await waitFor(() => expect(groupViewSwitchItems(view)).toEqual(["Chat", "Threads", "Board"]));
    expect(space.groupMessages.find((message) => message.id === "m1")?.text).toBe(
      "Original root text",
    );

    // Optional progressive disclosure: Edit Task refines title, tags, and assignee.
    await threadMenuAction(view, "edit");
    const edited = await waitFor(() => taskForm());
    expect(edited.querySelector("textarea")).toBeNull();
    flush(() =>
      fireEvent.input(edited.querySelector<HTMLInputElement>('input[name="task_title"]')!, {
        target: { value: "Ship launch checklist" },
      }),
    );
    flush(() =>
      fireEvent.input(edited.querySelector<HTMLInputElement>('input[name="task_tags"]')!, {
        target: { value: "tracked" },
      }),
    );
    flush(() =>
      fireEvent.change(edited.querySelector<HTMLSelectElement>('select[name="task_assignee"]')!, {
        target: { value: "b1" },
      }),
    );
    fireEvent.submit(edited.querySelector("form")!);
    await waitFor(() =>
      expect(space.taskUpdates).toContainEqual({
        task: "t1",
        title: "Ship launch checklist",
        assignee: "b1",
        tags: ["tracked"],
      }),
    );
    await waitFor(() => expect(document.querySelector("dialog")).toBeNull());
    await waitFor(() =>
      expect(view.container.querySelector("#thread-pane")?.textContent).toContain(
        "Ship launch checklist",
      ),
    );

    // D3: the task UI no longer offers Move to Draft.
    expect(
      [...view.container.querySelectorAll("button")].some(
        (known) => known.textContent?.trim() === "Move to Draft",
      ),
    ).toBe(false);
    flush(() => fireEvent.click(threadMore(view)));
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeTruthy());
    expect(document.querySelector('[data-task-menu-action="set-draft"]')).toBeNull();
    flush(() => fireEvent.click(threadMore(view)));
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeNull());

    // Switching to the Group's Board view renders the Task in its lane with its title.
    const boardTab = [
      ...view.container.querySelectorAll<HTMLButtonElement>('[aria-label="Group view"] button'),
    ].find((btn) => btn.textContent?.trim() === "Board");
    expect(boardTab).toBeTruthy();
    flush(() => fireEvent.click(boardTab!));
    await waitFor(() => expect(view.container.querySelector("#group-board-panel")).toBeTruthy());
    expect(view.container.querySelector("#group-board-panel")?.textContent).toContain(
      "Ship launch checklist",
    );
    // Opening the Task from Group Board labels the Thread close button "Back to Board".
    flush(() =>
      fireEvent.click(
        view.container.querySelector<HTMLElement>('#group-board-panel [data-task="t1"]')!,
      ),
    );
    await waitFor(() =>
      expect(view.container.querySelector('[aria-label="Back to Board"]')).toBeTruthy(),
    );
  });

  it("renders no TaskCard in the Group stream for any Task state", async () => {
    const view = await openGroup({
      messages: [
        messageFixture("m1", "Draft task"),
        messageFixture("m2", "Claimed task"),
        messageFixture("m3", "Failed task"),
        messageFixture("m4", "Completed task"),
      ],
      tasks: [
        taskFixture("t1", "m1", "draft"),
        taskFixture("t2", "m2", "claimed"),
        taskFixture("t3", "m3", "failed"),
        taskFixture("t4", "m4", "completed"),
      ],
    });
    expect(view.container.querySelectorAll(".task-card")).toHaveLength(0);
    expect(view.container.querySelector("#group-stream-panel")).toBeTruthy();
  });

  it("opens a Group Thread directly when clicking a 1:1 Chat task_ref Card and supports Group archive/restore", async () => {
    const group = groupFixture({ id: "g-proj", name: "Neha Dev" });
    const root = messageFixture("m-proj", "Redesign mobile details", "g-proj");
    space.groups = [group];
    space.groupMessages = [root];
    space.groupThreads = [summaryFixture(root)];
    space.messages = [
      {
        id: "dm-card",
        chat: space.chat.id,
        author: { kind: "bot", id: space.bot.id },
        acting: null,
        text: "",
        at: "2026-01-01T00:00:00.000Z",
        seq: "10",
        run: null,
        file: null,
        card: {
          kind: "task_ref",
          input: {
            task: "t-proj",
            group: "g-proj",
            thread: "m-proj",
            title: "Redesign mobile details",
            state: "draft",
          },
        },
      },
    ];
    const view = await renderApp();
    await waitFor(() =>
      expect(view.container.querySelector('[data-task-ref="t-proj"]')).toBeTruthy(),
    );
    expect(view.container.querySelector('[data-task-ref="t-proj"]')?.textContent).toContain(
      "Redesign mobile details",
    );
    expect(view.container.querySelector('[data-task-ref="t-proj"]')?.textContent).toContain(
      "Neha Dev",
    );

    flush(() => fireEvent.click(button(view, "Open Task: Redesign mobile details")));
    await waitFor(() =>
      expect(view.container.querySelector('[aria-label="Close Thread"]')).toBeTruthy(),
    );
    expect(view.container.textContent).toContain("Redesign mobile details");

    // Closing the Thread, leaving the Group, and returning must NOT re-open the
    // old Thread (verifying `threadRequest` was cleared on consume).
    flush(() => fireEvent.click(view.container.querySelector('[aria-label="Close Thread"]')!));
    await waitFor(() => expect(view.container.querySelector(".thread-view")).toBeNull());
    flush(() => fireEvent.click(view.container.querySelector(`[data-bot-row="${space.bot.id}"]`)!));
    await waitFor(() =>
      expect(view.container.querySelector('[data-task-ref="t-proj"]')).toBeTruthy(),
    );
    flush(() => fireEvent.click(view.container.querySelector('[data-group-row="g-proj"]')!));
    await waitFor(() =>
      expect(view.container.querySelector(".chat__name--group")?.textContent).toContain("Neha Dev"),
    );
    expect(view.container.querySelector(".thread-view")).toBeNull();

    // Archiving the Group from its roster menu makes it read-only and offers Restore.
    flush(() => fireEvent.click(button(view, "More actions for Neha Dev")));
    await waitFor(() =>
      expect(document.querySelector('[data-group-archive="g-proj"]')).toBeTruthy(),
    );
    flush(() => fireEvent.click(document.querySelector('[data-group-archive="g-proj"]')!));
    await waitFor(() => expect(document.querySelector('[role="alertdialog"]')).toBeTruthy());
    const confirmArchive = [
      ...document.querySelectorAll<HTMLButtonElement>('[role="alertdialog"] button'),
    ].find((btn) => btn.textContent?.trim() === "Archive Group");
    expect(confirmArchive).toBeTruthy();
    flush(() => fireEvent.click(confirmArchive!));
    await waitFor(() => expect(space.groupArchives).toEqual([{ group: "g-proj", archived: true }]));
    await waitFor(() =>
      expect(view.container.textContent).toContain("This Group is archived and read-only"),
    );

    // Restoring directly from the read-only banner re-enables the Group.
    flush(() => fireEvent.click(button(view, "Restore Group")));
    await waitFor(() =>
      expect(space.groupArchives).toEqual([
        { group: "g-proj", archived: true },
        { group: "g-proj", archived: false },
      ]),
    );
  });

  it("opens the in-place wait deck on the matching attention card from a 1:1 summary row", async () => {
    const groupId = "0190a5b0-0000-7000-8000-0000000000a1";
    const threadId = "0190a5b0-0000-7000-8000-0000000000a2";
    const waitTask = "0190a5b0-0000-7000-8000-0000000000a3";
    const group = groupFixture({ id: groupId, name: "Neha Dev" });
    const root = messageFixture(threadId, "Redesign mobile details", groupId);
    space.groups = [group];
    space.groupMessages = [root];
    space.groupThreads = [summaryFixture(root)];
    const approval = {
      approval: "a1",
      run: "r1",
      bot: space.bot.id,
      chat: space.chat.id,
      action: "act1",
      step: 1,
      tool: "shell",
      summary: "Run preview build",
      reason: "rule",
      seq: "9",
    } as Approval;
    space.approvals = [approval];
    const wait = { id: "a1", kind: "approval" as const, summary: "Run preview build" };
    space.messages = [
      {
        id: "dm-summary",
        chat: space.chat.id,
        author: { kind: "bot", id: space.bot.id },
        acting: null,
        text: "",
        at: "2027-01-01T09:00:00.000Z",
        seq: "10",
        run: null,
        file: null,
        card: {
          kind: "task_list",
          input: {
            title: "Daily summary",
            items: [
              {
                kind: "task",
                task: waitTask,
                group: groupId,
                thread: threadId,
                title: "Build mobile preview",
                state: "in_progress",
              },
            ],
            preserve_order: false,
            summary_bar: true,
          },
        },
        task_status: {
          hidden: false,
          items: [
            {
              kind: "task",
              task: waitTask,
              group: groupId,
              thread: threadId,
              title: "Build mobile preview",
              group_name: "Neha Dev",
              group_bot_count: 1,
              state: "in_progress",
              activity: "waiting",
              active_wait: wait,
            },
          ],
        },
      },
    ];
    const view = await openChat();
    await waitFor(() =>
      expect(
        view.container.querySelector('[data-task-status="taskStatus.state.needsYou"]'),
      ).toBeTruthy(),
    );
    const row = view.container.querySelector<HTMLButtonElement>("[data-task-status]")!;
    expect(row.textContent).toContain("Review");
    expect(row.getAttribute("aria-haspopup")).toBe("dialog");
    row.focus();
    flush(() => fireEvent.click(row));
    await waitFor(() => expect(screen.getByRole("dialog", { name: "Needs you" })).toBeTruthy());
    await waitFor(() => expect(document.querySelector('[data-triage-card="a1"]')).toBeTruthy());
    expect(view.container.querySelector('[aria-label="Close Thread"]')).toBeNull();
    flush(() => fireEvent.click(screen.getByRole("button", { name: "Close" })));
    await waitFor(() => expect(screen.queryByRole("dialog", { name: "Needs you" })).toBeNull());
    await waitFor(() => expect(document.activeElement).toBe(row));
    expect(view.container.querySelector('[aria-label="Close Thread"]')).toBeNull();
    expect(view.container.querySelector("[data-task-status]")).toBeTruthy();
  });

  it("falls back to the target Thread when a 1:1 wait pointer is expired or absent", async () => {
    const groupId = "0190a5b0-0000-7000-8000-0000000000b1";
    const threadId = "0190a5b0-0000-7000-8000-0000000000b2";
    const expiredTask = "0190a5b0-0000-7000-8000-0000000000b3";
    const blockedTask = "0190a5b0-0000-7000-8000-0000000000b4";
    const group = groupFixture({ id: groupId, name: "Neha Dev" });
    const root = messageFixture(threadId, "Redesign mobile details", groupId);
    space.groups = [group];
    space.groupMessages = [root];
    space.groupThreads = [summaryFixture(root)];
    space.messages = [
      {
        id: "dm-expired",
        chat: space.chat.id,
        author: { kind: "bot", id: space.bot.id },
        acting: null,
        text: "",
        at: "2027-01-01T09:00:00.000Z",
        seq: "10",
        run: null,
        file: null,
        card: {
          kind: "task_list",
          input: {
            title: "Daily summary",
            items: [
              {
                kind: "task",
                task: expiredTask,
                group: groupId,
                thread: threadId,
                title: "Build mobile preview",
                state: "in_progress",
              },
              {
                kind: "task",
                task: blockedTask,
                group: groupId,
                thread: threadId,
                title: "Open decision",
                state: "blocked",
              },
            ],
            preserve_order: false,
            summary_bar: true,
          },
        },
        task_status: {
          hidden: false,
          items: [
            {
              kind: "task",
              task: expiredTask,
              group: groupId,
              thread: threadId,
              title: "Build mobile preview",
              group_name: "Neha Dev",
              group_bot_count: 1,
              state: "in_progress",
              activity: "waiting",
              active_wait: { id: "gone", kind: "approval", summary: "Expired approval" },
            },
            {
              kind: "task",
              task: blockedTask,
              group: groupId,
              thread: threadId,
              title: "Open decision",
              group_name: "Neha Dev",
              group_bot_count: 1,
              state: "blocked",
              activity: "idle",
            },
          ],
        },
      },
    ];
    const view = await openChat();
    const rows = await waitFor(() => {
      const found = [...view.container.querySelectorAll<HTMLButtonElement>("[data-task-status]")];
      expect(found).toHaveLength(2);
      return found;
    });
    expect(rows[0]?.textContent).not.toContain("Review");
    expect(rows[0]?.getAttribute("aria-haspopup")).toBeNull();
    flush(() => fireEvent.click(rows[0]!));
    await waitFor(() =>
      expect(view.container.querySelector('[aria-label="Close Thread"]')).toBeTruthy(),
    );
    expect(view.container.textContent).toContain("Redesign mobile details");
  });

  it("lets a Group manager cancel and the Task owner reopen a completed Task from ThreadView", async () => {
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
    expect(view.container.querySelectorAll(".task-card")).toHaveLength(0);
    expect(view.container.querySelector("#group-stream-panel")).toBeTruthy();
    openThreadForMessage(view, "m1");
    const bar = await waitFor(() => threadTaskBar(view, "t1"));
    expect(bar.textContent).toContain("Ready");
    await threadMenuAction(view, "edit");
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
    await waitFor(() => expect(document.querySelector(".task-form")).toBeNull());
    await threadMenuAction(view, "cancel");
    await waitFor(() => expect(document.querySelector('[role="alertdialog"]')).toBeTruthy());
    expect(space.taskCancels).toEqual([]);
    flush(() =>
      fireEvent.click(
        document.querySelector<HTMLButtonElement>(
          '[role="alertdialog"] .dialog__foot .btn--danger',
        )!,
      ),
    );
    await waitFor(() => expect(space.taskCancels).toEqual(["t1"]));
    await waitFor(() => expect(threadTaskBar(view, "t1").textContent).toContain("Canceled"));

    openThreadForMessage(view, "m2");
    const completedBar = await waitFor(() => threadTaskBar(view, "t2"));
    expect(completedBar.textContent).toContain("Completed");
    await threadMenuAction(view, "reopen");
    await waitFor(() =>
      expect(space.taskSetStates).toContainEqual({ task: "t2", state: "in_progress" }),
    );
    await waitFor(() => expect(threadTaskBar(view, "t2").textContent).toContain("In progress"));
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
    expect(view.container.querySelectorAll(".task-card")).toHaveLength(0);
    openThreadForMessage(view, "m1");
    const bar = await waitFor(() => threadTaskBar(view, "t1"));
    expect(bar.textContent).toContain("Ready");
    expect(bar.querySelectorAll("button")).toHaveLength(0);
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
    space.boards = [boardFixture()];
    const view = await openChat();
    await openAllTasks(view);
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
    space.boards = [boardFixture()];
    const view = await openChat();
    await openAllTasks(view);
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
    await waitFor(() => expect(taskRows(view)[0]?.textContent).toContain("Second task"));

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
    expect(view.container.querySelectorAll(".task-card")).toHaveLength(0);
    openThreadForMessage(view, "m1");
    await waitFor(() => threadTaskBar(view, "t1"));
    const messagesBefore = space.groupMessages.length;
    await threadMenuAction(view, "edit");
    let form = taskForm();
    flush(() =>
      fireEvent.change(form.querySelector<HTMLSelectElement>('select[name="task_assignee"]')!, {
        target: { value: "b2" },
      }),
    );
    fireEvent.submit(form.querySelector("form")!);
    await waitFor(() => expect(space.taskUpdates).toContainEqual({ task: "t1", assignee: "b2" }));
    await waitFor(() => expect(document.querySelector(".task-form")).toBeNull());
    expect(space.groupMessages).toHaveLength(messagesBefore + 1);

    await threadMenuAction(view, "edit");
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

    await threadMenuAction(view, "edit");
    form = taskForm();
    const assigneeSelect = form.querySelector<HTMLSelectElement>('select[name="task_assignee"]')!;
    // A plain Group Task has no Board claimants, so editing it offers no Unassigned choice.
    expect([...assigneeSelect.options].map((option) => option.value)).not.toContain("");
  });

  it("keeps a same-named assignee apart in the Task editor", async () => {
    // A second Bot called "Scout" leaves a plain "Scout" naming neither one.
    const twin: Bot = { ...space.otherBot, id: "b5", name: "Scout", chat: "h5" };
    const group = groupFixture();
    group.members = [
      ...group.members,
      {
        member: { kind: "bot", id: "b5" },
        added_by: "u1",
        role: "post",
        subscription: "mentions",
      },
    ];
    const view = await openGroup({
      group,
      messages: [messageFixture("m1", "Twin work")],
      tasks: [taskFixture("t1", "m1", "ready", { assignee: "b5" })],
      extraBots: [twin],
    });
    expect(view.container.querySelectorAll(".task-card")).toHaveLength(0);
    openThreadForMessage(view, "m1");
    await waitFor(() => threadTaskBar(view, "t1"));
    await threadMenuAction(view, "edit");
    const form = taskForm();
    const assigneeSelect = form.querySelector<HTMLSelectElement>('select[name="task_assignee"]')!;
    const option = [...assigneeSelect.options].find((known) => known.value === "b5");
    expect(option?.textContent).toContain("Scout");
    expect(option?.textContent?.trim()).not.toBe("Scout");
  });

  it("keeps a canceled need visible and removable in the Task editor", async () => {
    const view = await openGroup({
      messages: [messageFixture("m1", "Blocked work"), messageFixture("m2", "Canceled need")],
      tasks: [
        taskFixture("t1", "m1", "waiting", { needs: ["t2"] }),
        taskFixture("t2", "m2", "canceled"),
      ],
    });
    expect(view.container.querySelectorAll(".task-card")).toHaveLength(0);
    openThreadForMessage(view, "m1");
    await waitFor(() => threadTaskBar(view, "t1"));
    await threadMenuAction(view, "edit");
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
    await waitFor(() => expect(document.querySelector(".task-form")).toBeNull());
    await threadMenuAction(view, "edit");
    const reopened = taskForm();
    expect(
      [...reopened.querySelectorAll<HTMLLabelElement>("label")].some((label) =>
        label.textContent?.includes("Canceled need"),
      ),
    ).toBe(false);
  });

  it("tracks a Thread in one click from ThreadView header and hides the Board switch when canceled", async () => {
    const bareRoot = messageFixture("m1", "@Scout");
    const firstReply: Message = {
      ...messageFixture("m2", "Redesign the onboarding checklist"),
      reply_to: "m1",
      thread_id: "m1",
      seq: "2",
    };
    const view = await openGroup({ messages: [bareRoot, firstReply] });

    // Open the untracked Thread and click header "Track on Board" (zero modal).
    flush(() => fireEvent.click(button(view, "Reply to Ada")));
    await waitFor(() => expect(view.container.querySelector("#thread-pane")).toBeTruthy());
    await waitFor(() =>
      expect(view.container.querySelector("#thread-pane")?.textContent).toContain(
        "Redesign the onboarding checklist",
      ),
    );
    flush(() => fireEvent.click(button(view, "Track on Board")));
    await waitFor(() =>
      expect(space.taskPromotes).toEqual([
        {
          message: "m1",
          title: "Redesign the onboarding checklist",
          state: "in_progress",
          assignee: null,
          tags: [],
          needs: [],
        },
      ]),
    );
    await waitFor(() => expect(view.container.querySelector("[data-thread-task]")).toBeTruthy());
    await waitFor(() =>
      expect(view.container.querySelector('[aria-label="Group view"]')).toBeTruthy(),
    );

    // Canceling the sole Task through the More menu and its shared confirmation
    // hides the auto-surfaced Group Board switch.
    await threadMenuAction(view, "cancel");
    await waitFor(() =>
      expect(document.querySelector('[role="alertdialog"]')?.textContent).toContain(
        "This can't be undone",
      ),
    );
    flush(() =>
      fireEvent.click(
        document.querySelector<HTMLButtonElement>(
          '[role="alertdialog"] .dialog__foot .btn--danger',
        )!,
      ),
    );
    await waitFor(() => expect(space.taskCancels).toEqual(["t1"]));
    await waitFor(() => expect(groupViewSwitchItems(view)).toEqual(["Chat", "Threads"]));
  });

  it("guides assignee selection when starting a Draft Task from ThreadView", async () => {
    const bareRoot = messageFixture("m1", "@Scout");
    const firstReply: Message = {
      ...messageFixture("m2", "Redesign the onboarding checklist"),
      reply_to: "m1",
      thread_id: "m1",
      seq: "2",
    };
    const view = await openGroup({
      messages: [bareRoot, firstReply],
      tasks: [taskFixture("t1", "m1", "draft", { assignee: null })],
    });
    flush(() => fireEvent.click(button(view, "Reply to Ada")));
    const row = await waitFor(() => threadTaskBar(view, "t1"));
    expect(row.textContent).toContain("Draft");
    const start = [...row.querySelectorAll<HTMLButtonElement>("button")].find(
      (known) => known.textContent?.trim() === "Start",
    );
    if (!start) throw new Error("no Start button on the Draft Task row");
    flush(() => fireEvent.click(start));
    const dialog = await waitFor(() => taskForm());
    expect(dialog.textContent).toContain("Start");
    flush(() =>
      fireEvent.change(dialog.querySelector<HTMLSelectElement>('select[name="task_assignee"]')!, {
        target: { value: "b1" },
      }),
    );
    fireEvent.submit(dialog.querySelector("form")!);
    await waitFor(() => expect(space.taskUpdates).toContainEqual({ task: "t1", assignee: "b1" }));
    await waitFor(() => expect(space.taskSetStates).toEqual([{ task: "t1", state: "ready" }]));
  });
});
