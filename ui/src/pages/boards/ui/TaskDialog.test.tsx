import { fireEvent, render, screen, waitFor, within } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import type {
  Account,
  Approval,
  ApprovalAudienceView,
  BoardView,
  Bot,
  Card,
  Commands,
  Computer,
  DeferredWakeItem,
  FileSummary,
  Group,
  Message,
  PageView,
  QuestionView,
  TaskView,
  ThreadSummary,
  User,
  VaultRequest,
  WorkPlan,
} from "@/shared/api";
import { ProtocolError } from "@/shared/api";
import { api } from "@/shared/http";
import { setLocale, t } from "@/shared/i18n";
import { createWorkPlanStore } from "@/shared/lib/chat";
import { setSpaceExternalOrigin, type TaskTarget } from "@/shared/lib/domain";
import { closeShortcutLayer } from "@/shared/lib/interaction";
import { stubMatchMedia } from "@/test/browserEnv";
import { element, mobile, useView } from "@/test/view";
import { VIEW_CARD_KIND } from "@/widgets/answer-cards";
import type { TaskDialogProps } from "../model/taskDialog";
import TaskDialog from "./TaskDialog";

useView();

const account = { id: "u1", display_name: "Ada", is_admin: true, role: "owner" } as Account;
const other = { id: "u2", display_name: "Linus", is_admin: true, role: "owner" } as Account;
const userOf = (known: Account): User => ({ ...known, authenticator: false }) as User;
const botOf = (overrides: Partial<Bot> = {}): Bot =>
  ({
    id: "b1",
    name: "Scout",
    owner: "u1",
    computer: "c1",
    picture: null,
    ...overrides,
  }) as unknown as Bot;
const computers: Computer[] = [
  { id: "c1", owner: "u1", kind: "local", name: "This PC" } as unknown as Computer,
];

const board: BoardView = {
  board: "board1",
  owner: "u2",
  name: "Launch Board",
  claimants: [],
  tags: [],
  created: "2026-01-01T00:00:00.000Z",
  standalone: true,
  members: [{ member: { kind: "user", id: "u1" }, role: "post" }],
  archived: false,
};

const group: Group = {
  id: "g1",
  owner: "u1",
  name: "Design",
  created: "2026-01-01T00:00:00.000Z",
  members: [{ member: { kind: "user", id: "u1" }, role: "manage" }],
  status: "idle",
  active_runs: [],
  deleted_bots: [],
} as unknown as Group;

function taskOf(overrides: Partial<TaskView> = {}): TaskView {
  return {
    task: "t1",
    group: "board1",
    root_message: "m1",
    thread: "m1",
    owner: "u1",
    assignee: "b1",
    tags: [],
    needs: [],
    state: "ready",
    active_run: null,
    claimed_by: null,
    created: "2026-01-01T09:00:00.000Z",
    changed_seq: "1",
    ...overrides,
  };
}

function deferredWake(overrides: Partial<DeferredWakeItem> = {}): DeferredWakeItem {
  return {
    bot: "b1",
    chat: "board1",
    acting: "u1",
    reason: "Check release CI",
    due_at: new Date(Date.now() + 5 * 60_000).toISOString(),
    created_at: new Date().toISOString(),
    consecutive_wakes: 0,
    max_wakes: 8,
    can_cancel: true,
    ...overrides,
  };
}

function messageOf(id: string, text: string, overrides: Partial<Message> = {}): Message {
  return {
    id,
    chat: "board1",
    author: { kind: "user", id: "u1" },
    acting: "u1",
    text,
    at: "2026-01-01T09:00:00.000Z",
    seq: id,
    run: null,
    file: null,
    ...overrides,
  };
}

function viewCardMessage(
  id: string,
  title: string,
  prompt: string,
  copy?: string,
  overrides: Partial<Message> = {},
): Message {
  return messageOf(id, "", {
    author: { kind: "bot", id: "b1" },
    card: {
      kind: VIEW_CARD_KIND,
      file: null,
      result: null,
      csp: null,
      input: {
        title,
        body: [{ kind: "detail", label: "Status", value: "Ready" }],
        actions: [
          { kind: "prompt", text: prompt },
          ...(copy === undefined ? [] : [{ kind: "copy", label: "Copy summary", text: copy }]),
        ],
      },
    } as unknown as Card,
    ...overrides,
  });
}

function approvalOf(overrides: Partial<Approval> = {}): Approval {
  return {
    approval: "a1",
    run: "r1",
    bot: "b1",
    chat: "board1",
    thread: "m1",
    action: "act1",
    step: 1,
    tool: "shell",
    summary: "printf hi",
    reason: "rule",
    rule: "rule1",
    acting: "u1",
    decided: null,
    expires_at: null,
    seq: "1",
    ...overrides,
  };
}

function questionOf(overrides: Partial<QuestionView> = {}): QuestionView {
  return {
    question: "q1",
    answer: null,
    message: "m-q",
    run: "r1",
    chat: "board1",
    bot: "b1",
    acting: "u1",
    step: 1,
    index: 0,
    call: "ask",
    input: { text: "Pick one", options: ["Staging", "Production"] },
    decision: null,
    expired: false,
    expires_at: null,
    closed: false,
    seq: "1",
    ...overrides,
  };
}

function audienceApprovalOf(overrides: Partial<ApprovalAudienceView> = {}): ApprovalAudienceView {
  return {
    approval: "a2",
    conversation: "board1",
    thread: "m1",
    bot: "b1",
    tool: "shell",
    summary: "printf hi",
    cautions: [],
    waiting_on: "u2",
    decided: null,
    can_answer: false,
    ...overrides,
  } as ApprovalAudienceView;
}

function fileOf(
  id: string,
  name: string,
  mediaType: string,
  overrides: Partial<FileSummary> = {},
): FileSummary {
  return {
    id,
    name,
    media_type: mediaType,
    size: 42,
    chat: "board1",
    sha256: "ab".repeat(32),
    author: { kind: "bot", id: "b1" },
    acting: "u1",
    at: "2026-01-01T09:00:00.000Z",
    seq: id,
    ...overrides,
  } as FileSummary;
}

function pageOf(id: string, title: string): PageView {
  return {
    id,
    chat: "board1",
    owner: "u1",
    bot: "b1",
    title,
    access: { kind: "owner_only" },
    read_only: false,
    current_version: 1,
    media_type: "text/html",
    size: 120,
    sha256: "ef".repeat(32),
    created: "2026-01-01T00:00:00.000Z",
    updated: "2026-01-01T00:00:00.000Z",
    seq: "5",
  } as PageView;
}

function deferred<T = void>() {
  let resolve!: (value: T | PromiseLike<T>) => void;
  let reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

interface Fixture {
  target?: TaskTarget;
  board?: BoardView | null;
  boards?: BoardView[];
  boardShow?: BoardView | null;
  groups?: Group[];
  bots?: Bot[];
  tasks?: TaskView[];
  titles?: Record<string, string>;
  archivedTitles?: Record<string, string>;
  threadStatus?: ThreadSummary["status"];
  threadLastActivity?: string;
  threadNextWakeAt?: string;
  threadWorkPlan?: Record<string, WorkPlan>;
  workPlans?: TaskDialogProps["workPlans"];
  connectionUncertain?: boolean;
  messages?: Message[] | ((args: Record<string, unknown>) => Message[]);
  approvals?:
    | Array<Approval | ApprovalAudienceView>
    | (() => Array<Approval | ApprovalAudienceView>);
  questions?: QuestionView[];
  files?: FileSummary[];
  pages?: Record<string, PageView>;
  initialTask?: TaskView | null;
  initialTitle?: string | null;
  approvalDecisions?: TaskDialogProps["approvalDecisions"];
  soloLocal?: boolean;
  credentials?: TaskDialogProps["credentials"];
  vaultEntries?: TaskDialogProps["vaultEntries"];
  nextRequest?: TaskDialogProps["nextRequest"];
  outsideFilter?: TaskDialogProps["outsideFilter"];
  events?: () => number;
  reject?: Record<string, unknown>;
  waitOn?: (name: string, args: Record<string, unknown>) => Promise<void> | undefined;
  supportsVoice?: boolean;
  deferredWakes?: DeferredWakeItem[];
  onOpenModelsSettings?: () => void;
  focusMessage?: TaskDialogProps["focusMessage"];
}

function renderDialog(options: Fixture = {}) {
  const target: TaskTarget = options.target ?? {
    kind: "board",
    container: "board1",
    task: "t1",
    thread: "m1",
  };
  const boardValue = options.board === undefined ? board : options.board;
  const boards = options.boards ?? (boardValue === null ? [] : [boardValue]);
  const groups = options.groups ?? [];
  const tasks = options.tasks ?? [taskOf()];
  const titles = options.titles ?? { m1: "Print hello" };
  const files = options.files ?? [];
  const pages = options.pages ?? {};
  const questions = options.questions ?? [];
  const reject = options.reject ?? {};
  const events = options.events ?? (() => 0);
  const handlers: Array<() => boolean> = [];
  const onClose = vi.fn();
  const onOpenSource = vi.fn();
  const onTaskChanged = vi.fn();
  const onOpenBotChat = vi.fn();
  const onOpenApprovalsSettings = vi.fn();
  const onVaultChanged = vi.fn();
  const onOpenAction = vi.fn(async () => null as string | null);

  const defaultMessages = [messageOf("m1", "Print hello", { chat: target.container })];
  const readMessages = (args: Record<string, unknown>) =>
    typeof options.messages === "function"
      ? options.messages(args)
      : (options.messages ?? defaultMessages);

  const command = vi.fn(async (name: string, args: Record<string, unknown> = {}) => {
    const gate = options.waitOn?.(name, args);
    if (gate !== undefined) await gate;
    if (Object.hasOwn(reject, name)) throw reject[name];
    switch (name) {
      case "task_show": {
        const found = tasks.find((known) => known.task === args.task);
        if (found === undefined) throw new ProtocolError("not_found", "no such Task");
        return found;
      }
      case "board_show":
        return options.boardShow ?? null;
      case "task_list":
        return tasks;
      case "group_threads_list":
        return Object.entries(
          args.archived === "only" ? (options.archivedTitles ?? {}) : titles,
        ).map(([id, preview]): ThreadSummary => {
          return {
            thread: {
              id,
              chat: String(args.group ?? ""),
              author: { kind: "user", id: "u1" },
              preview,
              created: "2026-01-01T09:00:00.000Z",
              created_seq: id,
              reply_count: 0,
              participants: [{ kind: "user", id: "u1" }],
              last_activity: options.threadLastActivity ?? "2026-01-01T09:00:00.000Z",
              last_activity_seq: id,
            },
            status: options.threadStatus ?? "idle",
            background: [],
            ...(options.threadWorkPlan?.[id] ? { work_plan: options.threadWorkPlan[id] } : {}),
            ...(options.threadNextWakeAt === undefined
              ? {}
              : { next_wake_at: options.threadNextWakeAt }),
          } as unknown as ThreadSummary;
        });
      case "file_list":
        return files;
      case "conversation_read": {
        if (args.before_seq !== undefined) return { messages: [], has_more: false };
        return { messages: readMessages(args), has_more: false };
      }
      case "approval_list":
        return typeof options.approvals === "function"
          ? options.approvals()
          : (options.approvals ?? []);
      case "question_list":
        return questions;
      case "run_show":
        return null;
      case "page_show": {
        const page = pages[String(args.page)];
        if (page === undefined) throw new ProtocolError("not_found", "no such Page");
        return page;
      }
      case "message_send":
        return { message: "m-sent", targets: [] };
      case "task_cancel":
        return { task: args.task, state: "canceled" };
      case "task_complete":
        return { task: args.task, state: "completed" };
      case "task_archive":
        return { task: args.task, archived: args.archived };
      case "task_reopen":
        return { task: args.task, state: "ready" };
      case "run_stop":
        return { run: args.run, status: "cancelled" };
      case "deferred_wake_list":
        return { wakes: (options.deferredWakes ?? []).map((wake) => ({ ...wake })) };
      default:
        return null;
    }
  });

  const props: TaskDialogProps = {
    target,
    initialTask:
      options.initialTask === undefined
        ? (tasks.find((known) => known.task === target.task) ?? null)
        : options.initialTask,
    initialTitle:
      options.initialTitle === undefined
        ? (titles[target.thread] ?? "Print hello")
        : options.initialTitle,
    account,
    boards,
    groups,
    users: [userOf(account), userOf(other)],
    bots: options.bots ?? [botOf()],
    computers,
    credentials: options.credentials ?? [],
    vaultEntries: options.vaultEntries ?? [],
    approvalDecisions: options.approvalDecisions,
    commands: {
      command,
      supportsVoiceInput: () => options.supportsVoice === true,
      connectionRevision: () => 0,
      supportsDeferredWakes: () => (options.deferredWakes?.length ?? 0) > 0,
      onDeferredWakeChanged: () => () => {},
    } as unknown as Commands,
    events,
    pageEvents: 0,
    peopleEvents: 0,
    soloLocal: options.soloLocal,
    publicPagesEnabled: false,
    onVaultChanged,
    onOpenBotChat,
    onOpenApprovalsSettings,
    onOpenModelsSettings: options.onOpenModelsSettings,
    onOpenAction,
    onOpenSource,
    onClose,
    onTaskChanged,
    onRegisterBack: (handler) => {
      handlers.push(handler);
    },
    nextRequest: options.nextRequest ?? null,
    outsideFilter: options.outsideFilter,
    workPlans: options.workPlans,
    connectionUncertain: options.connectionUncertain,
    focusMessage: options.focusMessage,
  };
  const view = render(() => <TaskDialog {...props} />);
  return {
    view,
    command,
    props,
    onClose,
    onOpenSource,
    onTaskChanged,
    onOpenBotChat,
    onOpenApprovalsSettings,
    onVaultChanged,
    onOpenAction,
    back: () => handlers.at(-1)?.() ?? false,
  };
}

function called(command: ReturnType<typeof vi.fn>, name: string): Array<Record<string, unknown>> {
  return command.mock.calls
    .filter((call) => call[0] === name)
    .map((call) => (call[1] ?? {}) as Record<string, unknown>);
}

describe("TaskDialog", () => {
  it("offers Archive and Restore in the menu and restores an archived Task from its banner", async () => {
    const completed = taskOf({ state: "completed", title: "Done work" });
    const fixture = renderDialog({ tasks: [completed] });
    const dialog = await waitFor(() => within(document.body).getByRole("dialog"));
    flush(() =>
      fireEvent.click(
        within(dialog).getByRole<HTMLButtonElement>("button", { name: /More actions/ }),
      ),
    );
    const archive = await waitFor(() => {
      const found = document.querySelector<HTMLButtonElement>('[data-task-action="archive"]');
      if (!found) throw new Error("no archive action in the Task card menu");
      return found;
    });
    flush(() => fireEvent.click(archive));
    await waitFor(() =>
      expect(called(fixture.command, "task_archive")).toContainEqual({
        task: "t1",
        archived: true,
      }),
    );
    fixture.view.unmount();

    const archived = taskOf({
      state: "completed",
      title: "Done work",
      archived_at: "2026-01-02T00:00:00.000Z",
    });
    const restored = renderDialog({ tasks: [archived] });
    await waitFor(() =>
      expect(document.body.textContent).toContain(
        "Archived · Sending a new message restores it to the list",
      ),
    );
    const restoredDialog = await waitFor(() => within(document.body).getByRole("dialog"));
    const restore = await waitFor(() =>
      within(restoredDialog).getByRole<HTMLButtonElement>("button", { name: "Restore" }),
    );
    flush(() => fireEvent.click(restore));
    await waitFor(() =>
      expect(called(restored.command, "task_archive")).toContainEqual({
        task: "t1",
        archived: false,
      }),
    );
    flush(() =>
      fireEvent.click(
        within(restoredDialog).getByRole<HTMLButtonElement>("button", { name: /More actions/ }),
      ),
    );
    const unarchive = await waitFor(() => {
      const found = document.querySelector<HTMLButtonElement>('[data-task-action="unarchive"]');
      if (!found) throw new Error("no unarchive action in the Task card menu");
      return found;
    });
    flush(() => fireEvent.click(unarchive));
    await waitFor(() =>
      expect(called(restored.command, "task_archive").length).toBeGreaterThanOrEqual(2),
    );
    restored.view.unmount();

    const readBoard: BoardView = {
      ...board,
      members: [{ member: { kind: "user", id: "u1" }, role: "read" }],
    };
    const readOnly = renderDialog({ board: readBoard, tasks: [archived] });
    await waitFor(() =>
      expect(document.body.textContent).toContain(
        "Archived · Sending a new message restores it to the list",
      ),
    );
    const readOnlyDialog = await waitFor(() => within(document.body).getByRole("dialog"));
    expect(within(readOnlyDialog).queryByRole("button", { name: "Restore" })).toBeNull();
  });

  it("names an archived Task without an explicit title from the archived Thread preview", async () => {
    const archived = taskOf({
      state: "completed",
      archived_at: "2026-01-02T00:00:00.000Z",
    });
    const fixture = renderDialog({
      tasks: [archived],
      titles: {},
      initialTitle: null,
      archivedTitles: { m1: "Archived thread preview" },
    });
    await waitFor(() =>
      expect(
        within(document.body).getByRole<HTMLHeadingElement>("heading", { level: 1 }).textContent,
      ).toBe("Archived thread preview"),
    );
    expect(called(fixture.command, "group_threads_list")).toContainEqual({
      group: "board1",
      archived: "only",
      threads: ["m1"],
    });
    fixture.view.unmount();

    const titled = taskOf({
      state: "completed",
      title: "Explicit archived title",
      archived_at: "2026-01-02T00:00:00.000Z",
    });
    const explicit = renderDialog({
      tasks: [titled],
      titles: {},
      initialTitle: null,
    });
    await waitFor(() =>
      expect(
        within(document.body).getByRole<HTMLHeadingElement>("heading", { level: 1 }).textContent,
      ).toBe("Explicit archived title"),
    );
    expect(
      called(explicit.command, "group_threads_list").filter((args) => args.archived === "only"),
    ).toEqual([]);
  });

  it("opens as a labelled dialog with the first snapshot and focuses a non-input control", async () => {
    const gate = deferred();
    const fixture = renderDialog({
      tasks: [taskOf({ tags: ["ops"] })],
      waitOn: (name) => (name === "task_show" ? gate.promise : undefined),
    });
    const dialog = element<HTMLElement>(fixture.view, ".task-dialog");
    const title = element<HTMLHeadingElement>(fixture.view, ".task-dialog__title");
    expect(title.textContent).toBe("Print hello");
    expect(dialog.getAttribute("role")).toBe("dialog");
    expect(dialog.getAttribute("aria-modal")).toBe("true");
    expect(dialog.getAttribute("aria-labelledby")).toBe(title.id);
    expect(dialog.dataset.task).toBe("t1");
    expect(dialog.classList.contains("dialog--lg")).toBe(true);
    expect(element(fixture.view, ".task-dialog-layer")).toBeTruthy();
    expect(element(fixture.view, ".task-dialog__source").textContent).toContain("Launch Board");
    expect(element(fixture.view, ".task-dialog__source-name").textContent).toBe("Launch Board");
    expect(element(fixture.view, ".task-dialog__close").getAttribute("aria-label")).toBe(
      t("boards.dialog.close"),
    );
    expect(document.querySelector(".task-dialog__back")).toBeNull();
    const scroll = element<HTMLElement>(fixture.view, ".task-dialog__scroll");
    const composer = element<HTMLElement>(fixture.view, ".task-dialog__composer");
    expect(scroll.contains(composer)).toBe(false);
    expect(element<HTMLTextAreaElement>(fixture.view, "textarea.task-dialog__input").name).toBe(
      "task_reply",
    );
    expect(element(fixture.view, "button.task-dialog__send")).toBeTruthy();
    // While the authoritative read is still loading the card stays a loading
    // state, never an error state.
    expect(document.querySelector(".task-dialog__error-state")).toBeNull();
    expect(document.querySelector(".task-dialog__outside-filter")).toBeNull();
    await waitFor(() => expect(document.activeElement).toBe(dialog));
    expect(document.activeElement).not.toBe(
      element<HTMLTextAreaElement>(fixture.view, "textarea.task-dialog__input"),
    );

    gate.resolve();
    await waitFor(() =>
      expect(element(fixture.view, ".task-dialog__byline").textContent).toContain("Scout"),
    );
    expect(element(fixture.view, ".task-dialog__byline").textContent).toContain(
      t("task.state.ready"),
    );
    expect(element(fixture.view, ".task-dialog__byline").textContent).toContain("ops");
    expect(element(fixture.view, ".task-dialog__byline").textContent).toContain(
      t("boards.threadOwner", { name: "Ada" }),
    );
    expect(called(fixture.command, "task_show")).toEqual([{ task: "t1" }]);
    expect(called(fixture.command, "task_list")).toEqual([{ board: "board1" }]);
    expect(called(fixture.command, "group_threads_list")).toEqual([
      { group: "board1", threads: ["m1"] },
    ]);
    expect(called(fixture.command, "file_list")).toEqual([{ chat: "board1" }]);
    expect(called(fixture.command, "conversation_read")).toEqual([
      { conversation: "board1", thread: "m1", limit: 50 },
    ]);
  });

  it("shows the in-progress live state and continues a failed or stalled Task with mentions", async () => {
    const failed = renderDialog({
      tasks: [taskOf({ state: "in_progress" })],
      threadStatus: "failed",
    });
    await waitFor(() => expect(element(failed.view, "[data-task-recovery]")).toBeTruthy());
    const failedRow = element<HTMLElement>(failed.view, "[data-task-recovery]");
    expect(failedRow.textContent).toContain(t("boards.task.failed"));
    expect(failedRow.hasAttribute("role")).toBe(false);
    expect(element(failed.view, "[data-task-byline]").textContent).not.toContain(
      t("boards.task.failed"),
    );
    const input = element<HTMLTextAreaElement>(failed.view, "textarea");
    flush(() => fireEvent.input(input, { target: { value: "keep this draft" } }));
    const primary = within(failedRow).getByRole("button", { name: t("chat.activity.continue") });
    expect(primary.className).toContain("btn--primary");
    flush(() => fireEvent.click(primary));
    await waitFor(() =>
      expect(called(failed.command, "message_send")).toEqual([
        {
          chat: "board1",
          text: "@Scout Continue",
          reply_to: "m1",
          locale: "en-US",
          mentions: ["b1"],
        },
      ]),
    );
    expect(input.value).toBe("keep this draft");
    failed.view.unmount();

    const stalled = renderDialog({
      tasks: [taskOf({ state: "in_progress" })],
      threadLastActivity: new Date(Date.now() - 2 * 3_600_000).toISOString(),
    });
    await waitFor(() => expect(element(stalled.view, "[data-task-recovery]")).toBeTruthy());
    const stalledRow = element<HTMLElement>(stalled.view, "[data-task-recovery]");
    expect(stalledRow.textContent).toContain(t("boards.task.notRunningAt", { time: "2h ago" }));
    const quiet = within(stalledRow).getByRole("button", { name: t("chat.activity.continue") });
    expect(quiet.className).toContain("btn--quiet");
    stalled.view.unmount();

    const waking = renderDialog({
      tasks: [taskOf({ state: "in_progress" })],
      threadNextWakeAt: "2099-01-01T00:00:00.000Z",
    });
    await waitFor(() =>
      expect(element(waking.view, "[data-task-byline]").textContent).toContain(
        t("task.state.in_progress"),
      ),
    );
    expect(waking.view.container.querySelector("[data-task-recovery]")).toBeNull();
    waking.view.unmount();

    const failing = renderDialog({
      tasks: [taskOf({ state: "in_progress" })],
      threadStatus: "failed",
      reject: { message_send: new ProtocolError("closed", "network") },
    });
    await waitFor(() => expect(element(failing.view, "[data-task-recovery]")).toBeTruthy());
    const failingRow = element<HTMLElement>(failing.view, "[data-task-recovery]");
    flush(() =>
      fireEvent.click(
        within(failingRow).getByRole("button", { name: t("chat.activity.continue") }),
      ),
    );
    await waitFor(() => {
      const alerts = screen.getAllByRole("alert");
      expect(alerts.some((alert) => alert.textContent?.includes(t("error.unreachable")))).toBe(
        true,
      );
    });
    expect(called(failing.command, "message_send")).toHaveLength(1);
    failing.view.unmount();
  });

  it("uses Group run signals and hides live state while the connection is uncertain", async () => {
    const runningGroup = {
      ...group,
      id: "g1",
      active_runs: [{ run: "r1", bot: "b1", status: "running", thread_id: "m1" }],
    } as unknown as Group;
    const active = renderDialog({
      target: { kind: "group", container: "g1", task: "t1", thread: "m1" },
      groups: [runningGroup],
      tasks: [taskOf({ group: "g1", state: "in_progress" })],
    });
    await waitFor(() =>
      expect(element(active.view, "[data-task-byline]").textContent).toContain(
        t("group.directory.working"),
      ),
    );
    expect(active.view.container.querySelector("[data-task-recovery]")).toBeNull();
    active.view.unmount();

    const uncertain = renderDialog({
      tasks: [taskOf({ state: "in_progress" })],
      threadStatus: "failed",
      connectionUncertain: true,
    });
    await waitFor(() =>
      expect(element(uncertain.view, "[data-task-byline]").textContent).toContain(
        t("task.state.in_progress"),
      ),
    );
    expect(uncertain.view.container.querySelector("[data-task-recovery]")).toBeNull();
  });

  it("shows a paused Task and continues it with a quiet reply", async () => {
    const paused = renderDialog({
      tasks: [taskOf({ state: "paused" })],
    });
    await waitFor(() => expect(element(paused.view, "[data-task-recovery]")).toBeTruthy());
    const row = element<HTMLElement>(paused.view, "[data-task-recovery]");
    expect(row.textContent).toContain(t("task.state.paused"));
    expect(within(row).queryByRole("button", { name: t("task.setState.toReady") })).toBeNull();
    const button = within(row).getByRole("button", { name: t("chat.activity.continue") });
    expect(button.className).toContain("btn--quiet");
    flush(() => fireEvent.click(button));
    await waitFor(() =>
      expect(called(paused.command, "message_send")).toEqual([
        {
          chat: "board1",
          text: "@Scout Continue",
          reply_to: "m1",
          locale: "en-US",
          mentions: ["b1"],
        },
      ]),
    );
    expect(called(paused.command, "task_set_state")).toEqual([]);
  });

  it("resumes an unassigned paused standalone Board Task by setting it Ready", async () => {
    const paused = renderDialog({
      tasks: [taskOf({ state: "paused", assignee: null })],
    });
    await waitFor(() => expect(element(paused.view, "[data-task-recovery]")).toBeTruthy());
    const row = element<HTMLElement>(paused.view, "[data-task-recovery]");
    expect(row.textContent).toContain(t("task.state.paused"));
    expect(within(row).queryByRole("button", { name: t("chat.activity.continue") })).toBeNull();
    const start = within(row).getByRole("button", { name: t("task.setState.toReady") });
    flush(() => fireEvent.click(start));
    await waitFor(() =>
      expect(called(paused.command, "task_set_state")).toEqual([{ task: "t1", state: "ready" }]),
    );
    expect(called(paused.command, "message_send")).toEqual([]);
  });

  it("folds the Task state timeline into the byline and reuses the loaded task_show data", async () => {
    const history = [
      {
        seq: "1",
        at: "2026-01-01T09:00:00.000Z",
        to: "ready" as const,
        source: "runtime" as const,
      },
      {
        seq: "2",
        at: "2026-01-01T09:05:00.000Z",
        from: "ready" as const,
        to: "claimed" as const,
        source: "runtime" as const,
        actor: "b1",
      },
      {
        seq: "3",
        at: "2026-01-01T09:10:00.000Z",
        from: "in_progress" as const,
        to: "blocked" as const,
        source: "bot" as const,
        actor: "b1",
        reason: "Waiting on owner D1–D2",
      },
      {
        seq: "4",
        at: "2026-01-01T09:15:00.000Z",
        from: "blocked" as const,
        to: "in_progress" as const,
        source: "user" as const,
        actor: "u1",
      },
      {
        seq: "5",
        at: "2026-01-01T09:20:00.000Z",
        from: "in_progress" as const,
        to: "completed" as const,
        source: "user" as const,
        actor: "u2",
        reason: "Delivered",
      },
      {
        seq: "6",
        at: "2026-01-01T09:25:00.000Z",
        from: "claimed" as const,
        to: "in_progress" as const,
        source: "runtime" as const,
      },
    ];
    const fixture = renderDialog({
      tasks: [taskOf({ state: "completed", state_history: history })],
    });
    await waitFor(() => expect(document.body.textContent).toContain(t("task.state.completed")));
    const details = document.querySelector<HTMLDetailsElement>("[data-task-history]");
    if (!details) throw new Error("no folded state history in the byline");
    expect(details.open).toBe(false);
    expect(called(fixture.command, "task_show")).toHaveLength(1);
    const summary = details.querySelector<HTMLElement>("summary");
    if (!summary) throw new Error("no state history trigger");
    flush(() => fireEvent.click(summary));
    await waitFor(() => expect(details.open).toBe(true));
    expect(details.textContent).toContain("Runtime");
    expect(details.textContent).toContain("Scout");
    expect(details.textContent).toContain("You");
    expect(details.textContent).toContain("Linus");
    expect(details.textContent).toContain("Resumed automatically after your reply");
    expect(details.textContent).toContain("Waiting on owner D1–D2");
    expect(details.textContent).toContain("Delivered");
    expect(details.querySelector('[data-history-seq="6"]')).toBeNull();
    expect(called(fixture.command, "task_show")).toHaveLength(1);
    fixture.view.unmount();

    // A pre-timeline Task degrades quietly with no entry and no error.
    const legacy = renderDialog({ tasks: [taskOf({ state: "ready" })] });
    await waitFor(() => expect(document.body.textContent).toContain(t("task.state.ready")));
    expect(document.querySelector("[data-task-history]")).toBeNull();
    expect(called(legacy.command, "task_show")).toHaveLength(1);
    legacy.view.unmount();
  });

  it("reopens a completed Task into In progress from the More menu", async () => {
    const fixture = renderDialog({ tasks: [taskOf({ state: "completed" })] });
    await waitFor(() => expect(within(document.body).getByRole("dialog")).toBeTruthy());
    flush(() =>
      fireEvent.click(within(document.body).getByRole("button", { name: /More actions/ })),
    );
    const reopen = await waitFor(() => {
      const found = document.querySelector<HTMLButtonElement>('[data-task-action="reopen"]');
      if (!found) throw new Error("no reopen action");
      return found;
    });
    expect(document.querySelector('[data-task-action="complete"]')).toBeNull();
    flush(() => fireEvent.click(reopen));
    await waitFor(() =>
      expect(called(fixture.command, "task_set_state")).toEqual([
        { task: "t1", state: "in_progress" },
      ]),
    );
  });

  it("marks a Task complete from the More menu and confirms first while an active Run exists", async () => {
    const idle = renderDialog({ tasks: [taskOf({ state: "ready" })] });
    await waitFor(() => expect(within(document.body).getByRole("dialog")).toBeTruthy());
    flush(() =>
      fireEvent.click(within(document.body).getByRole("button", { name: /More actions/ })),
    );
    const idleComplete = await waitFor(() => {
      const found = document.querySelector<HTMLButtonElement>('[data-task-action="complete"]');
      if (!found) throw new Error("no complete action");
      return found;
    });
    expect(idleComplete.getAttribute("data-task-menu-action")).toBe("complete");
    expect(idleComplete.textContent).toContain(t("task.complete"));
    const idleActions = [...document.querySelectorAll<HTMLButtonElement>("[data-task-action]")].map(
      (item) => item.dataset.taskAction,
    );
    expect(idleActions).toEqual(["copy-link", "complete", "open-source", "edit", "cancel"]);
    expect(document.querySelectorAll('[role="menu"] [role="separator"]')).toHaveLength(2);
    flush(() => fireEvent.click(idleComplete));
    await waitFor(() => expect(called(idle.command, "task_complete")).toEqual([{ task: "t1" }]));
    expect(within(document.body).queryByRole("button", { name: t("task.complete") })).toBeNull();
    idle.view.unmount();

    const running = renderDialog({
      tasks: [taskOf({ state: "claimed", active_run: "r1" })],
    });
    await waitFor(() => expect(within(document.body).getByRole("dialog")).toBeTruthy());
    flush(() =>
      fireEvent.click(within(document.body).getByRole("button", { name: /More actions/ })),
    );
    const runningComplete = await waitFor(() => {
      const found = document.querySelector<HTMLButtonElement>('[data-task-action="complete"]');
      if (!found) throw new Error("no complete action");
      return found;
    });
    const runningActions = [
      ...document.querySelectorAll<HTMLButtonElement>("[data-task-action]"),
    ].map((item) => item.dataset.taskAction);
    expect(runningActions).toEqual([
      "copy-link",
      "complete",
      "stop",
      "open-source",
      "edit",
      "cancel",
    ]);
    flush(() => fireEvent.click(runningComplete));
    await waitFor(() =>
      expect(within(document.body).getByRole("button", { name: t("task.complete") })).toBeTruthy(),
    );
    expect(called(running.command, "task_complete")).toEqual([]);
    flush(() =>
      fireEvent.click(within(document.body).getByRole("button", { name: t("task.complete") })),
    );
    await waitFor(() => expect(called(running.command, "task_complete")).toEqual([{ task: "t1" }]));
    await waitFor(() =>
      expect(within(document.body).queryByRole("button", { name: t("task.complete") })).toBeNull(),
    );
    running.view.unmount();

    const cancelling = renderDialog({
      tasks: [taskOf({ state: "claimed", active_run: "r1" })],
    });
    await waitFor(() => expect(within(document.body).getByRole("dialog")).toBeTruthy());
    flush(() =>
      fireEvent.click(within(document.body).getByRole("button", { name: /More actions/ })),
    );
    const cancellingComplete = await waitFor(() => {
      const found = document.querySelector<HTMLButtonElement>('[data-task-action="complete"]');
      if (!found) throw new Error("no complete action");
      return found;
    });
    flush(() => fireEvent.click(cancellingComplete));
    await waitFor(() =>
      expect(within(document.body).getByRole("button", { name: t("task.complete") })).toBeTruthy(),
    );
    flush(() =>
      fireEvent.click(within(document.body).getByRole("button", { name: t("common.cancel") })),
    );
    await waitFor(() =>
      expect(within(document.body).queryByRole("button", { name: t("task.complete") })).toBeNull(),
    );
    expect(called(cancelling.command, "task_complete")).toEqual([]);
    flush(() =>
      fireEvent.click(within(document.body).getByRole("button", { name: /More actions/ })),
    );
    await waitFor(() =>
      expect(document.querySelector('[data-task-action="complete"]')).toBeTruthy(),
    );
    cancelling.view.unmount();
  });

  it("derives every Task menu list from the shared order with no Move to Draft", async () => {
    const cases: Array<{ task: TaskView; expected: string[]; separators: number }> = [
      {
        task: taskOf({ state: "ready" }),
        expected: ["copy-link", "complete", "open-source", "edit", "cancel"],
        separators: 2,
      },
      {
        task: taskOf({ state: "claimed", active_run: "r1" }),
        expected: ["copy-link", "complete", "stop", "open-source", "edit", "cancel"],
        separators: 2,
      },
      {
        task: taskOf({ state: "completed" }),
        expected: ["copy-link", "reopen", "open-source", "edit", "archive"],
        separators: 1,
      },
      {
        task: taskOf({ state: "failed" }),
        expected: ["copy-link", "complete", "retry", "open-source", "edit", "cancel"],
        separators: 2,
      },
      {
        task: taskOf({ state: "draft", assignee: null }),
        expected: ["copy-link", "complete", "set-ready", "open-source", "edit", "cancel"],
        separators: 2,
      },
      {
        task: taskOf({ state: "paused", assignee: null }),
        expected: ["copy-link", "set-ready", "open-source", "edit", "cancel"],
        separators: 2,
      },
      {
        task: taskOf({ state: "canceled" }),
        expected: ["copy-link", "open-source", "edit", "archive"],
        separators: 1,
      },
    ];
    for (const entry of cases) {
      const fixture = renderDialog({ tasks: [entry.task] });
      const dialog = await waitFor(() => {
        const found = document.querySelector<HTMLElement>('[role="dialog"]');
        if (!found) throw new Error("no task dialog");
        return found;
      });
      flush(() =>
        fireEvent.click(
          within(dialog).getByRole<HTMLButtonElement>("button", { name: /More actions/ }),
        ),
      );
      const menu = await waitFor(() => {
        const found = document.querySelector<HTMLElement>('[role="menu"]');
        if (!found) throw new Error("no task menu");
        return found;
      });
      const actions = [...menu.querySelectorAll<HTMLButtonElement>("[data-task-action]")].map(
        (item) => item.dataset.taskAction,
      );
      expect(actions).toEqual(entry.expected);
      expect(menu.querySelectorAll('[role="separator"]')).toHaveLength(entry.separators);
      expect(actions).not.toContain("set-draft");
      fixture.view.unmount();
      await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeNull());
    }
  });

  it("refuses a duplicate complete confirmation while the first write is pending", async () => {
    const gate = deferred();
    const fixture = renderDialog({
      tasks: [taskOf({ state: "claimed", active_run: "r1" })],
      waitOn: (name) => (name === "task_complete" ? gate.promise : undefined),
    });
    const dialog = await waitFor(() => {
      const found = document.querySelector<HTMLElement>('[role="dialog"]');
      if (!found) throw new Error("no task dialog");
      return found;
    });
    flush(() =>
      fireEvent.click(
        within(dialog).getByRole<HTMLButtonElement>("button", { name: /More actions/ }),
      ),
    );
    const menu = await waitFor(() => {
      const found = document.querySelector<HTMLElement>('[role="menu"]');
      if (!found) throw new Error("no task menu");
      return found;
    });
    flush(() =>
      fireEvent.click(menu.querySelector<HTMLButtonElement>('[data-task-action="complete"]')!),
    );
    const confirm = await waitFor(() => {
      const found = [...document.querySelectorAll<HTMLButtonElement>("button")].find(
        (button) =>
          !button.hidden &&
          button.closest("[hidden]") === null &&
          button.textContent?.trim() === t("task.complete") &&
          button.closest('[role="menu"]') === null,
      );
      if (!found) throw new Error("no complete confirmation button");
      return found;
    });
    flush(() => fireEvent.click(confirm));
    await waitFor(() => expect(called(fixture.command, "task_complete")).toHaveLength(1));
    flush(() => fireEvent.click(confirm));
    expect(called(fixture.command, "task_complete")).toHaveLength(1);
    gate.resolve();
    await waitFor(() =>
      expect(
        [...document.querySelectorAll<HTMLButtonElement>("button")].some(
          (button) =>
            !button.hidden &&
            button.closest("[hidden]") === null &&
            button.textContent?.trim() === t("task.complete") &&
            button.closest('[role="menu"]') === null,
        ),
      ).toBe(false),
    );
  });

  it("keeps the same dialog DOM and structure on a phone viewport", async () => {
    mobile();
    const fixture = renderDialog();
    await waitFor(() => expect(element(fixture.view, ".task-dialog__title")).toBeTruthy());
    const dialog = element<HTMLElement>(fixture.view, ".task-dialog");
    expect(dialog.classList.contains("dialog--lg")).toBe(true);
    expect(element(fixture.view, "button.task-dialog__close")).toBeTruthy();
    expect(element(fixture.view, ".task-dialog__composer")).toBeTruthy();
    expect(dialog.querySelector(".task-dialog__scroll .task-dialog__composer")).toBeNull();
  });

  it("expands a phone Task reply composer to the stacked sheet for a multi-line draft", async () => {
    stubMatchMedia({ width: 390, queries: { "(max-width: 560px)": true } });
    renderDialog();
    const input = await waitFor(() =>
      screen.getByRole<HTMLTextAreaElement>("textbox", { name: t("boards.threadReply") }),
    );
    const form = input.closest("form");
    if (!form) throw new Error("no Task reply form");
    expect(form.classList.contains("task-dialog__composer--multiline")).toBe(false);

    flush(() => fireEvent.input(input, { target: { value: "One line" } }));
    await waitFor(() =>
      expect(form.classList.contains("task-dialog__composer--multiline")).toBe(false),
    );

    flush(() => fireEvent.input(input, { target: { value: "First line\nSecond line" } }));
    await waitFor(() =>
      expect(form.classList.contains("task-dialog__composer--multiline")).toBe(true),
    );

    flush(() => fireEvent.input(input, { target: { value: "" } }));
    await waitFor(() =>
      expect(form.classList.contains("task-dialog__composer--multiline")).toBe(false),
    );
  });

  it("drops the phone Task reply multiline sheet while dictation replaces the field", async () => {
    stubMatchMedia({ width: 390, queries: { "(max-width: 560px)": true } });
    class FakeMediaRecorder {
      static isTypeSupported = () => true;
      mimeType = "audio/webm;codecs=opus";
      state = "inactive";
      ondataavailable: ((event: { data: Blob }) => void) | null = null;
      onstop: (() => void) | null = null;
      start() {
        this.state = "recording";
      }
      stop() {
        this.state = "inactive";
        queueMicrotask(() => this.onstop?.());
      }
    }
    Object.defineProperty(window.navigator, "mediaDevices", {
      configurable: true,
      value: { getUserMedia: vi.fn(async () => ({ getTracks: () => [{ stop: vi.fn() }] })) },
    });
    vi.stubGlobal("MediaRecorder", FakeMediaRecorder);
    const auto = {
      provider_id: "p1",
      provider_name: "OpenAI",
      provider_scope: "space" as const,
      model_id: "m1",
      model: "gpt-4o-transcribe",
      display_name: "GPT-4o Transcribe",
    };
    vi.spyOn(api, "voiceConfig").mockResolvedValue({
      available: true,
      auto,
      models: [auto],
    });
    try {
      renderDialog({ supportsVoice: true });
      const input = await waitFor(() =>
        screen.getByRole<HTMLTextAreaElement>("textbox", { name: t("boards.threadReply") }),
      );
      const form = input.closest("form");
      if (!form) throw new Error("no Task reply form");
      flush(() => fireEvent.input(input, { target: { value: "First line\nSecond line" } }));
      await waitFor(() =>
        expect(form.classList.contains("task-dialog__composer--multiline")).toBe(true),
      );
      const mic = screen.getByRole<HTMLButtonElement>("button", {
        name: t("chatActions.dictation.start"),
      });
      await waitFor(() => expect(mic.disabled).toBe(false));
      flush(() => fireEvent.click(mic));
      await waitFor(() =>
        expect(screen.queryByRole("textbox", { name: t("boards.threadReply") })).toBeNull(),
      );
      expect(form.classList.contains("task-dialog__composer--multiline")).toBe(false);
      flush(() =>
        fireEvent.click(
          screen.getByRole<HTMLButtonElement>("button", {
            name: t("chatActions.dictation.cancel"),
          }),
        ),
      );
      await waitFor(() =>
        expect(screen.getByRole("textbox", { name: t("boards.threadReply") })).toBeTruthy(),
      );
      await waitFor(() =>
        expect(form.classList.contains("task-dialog__composer--multiline")).toBe(true),
      );
    } finally {
      Reflect.deleteProperty(window.navigator, "mediaDevices");
      vi.unstubAllGlobals();
    }
  });

  it("shows the reader's requests first and keeps another member's wait honest", async () => {
    const task = taskOf({ state: "blocked" });
    const otherWait = audienceApprovalOf({ waiting_on: "u2", can_answer: false });
    const waiting = renderDialog({ tasks: [task], approvals: [otherWait] });
    await waitFor(() => expect(element(waiting.view, ".task-dialog__requests")).toBeTruthy());
    expect(element(waiting.view, ".task-dialog__requests .approval").textContent).toContain(
      t("group.approval.waiting", { name: "Linus" }),
    );
    expect(element(waiting.view, ".task-dialog__pending").textContent).toContain(
      t("boards.dialog.waitingApprovalOther"),
    );
    expect(document.querySelector(".task-dialog__requests .approval__actions")).toBeNull();
    waiting.view.unmount();

    const none = renderDialog({ tasks: [task], approvals: [] });
    await waitFor(() => expect(element(none.view, ".task-dialog__pending")).toBeTruthy());
    expect(element(none.view, ".task-dialog__pending").textContent).toContain(
      t("boards.dialog.waitingReply"),
    );
    expect(document.querySelector(".task-dialog__requests")).toBeNull();
  });

  it("submits one waiting approval once, keeps it on failure, and merges another client's answer", async () => {
    const pending = deferred();
    const task = taskOf({ state: "blocked" });
    const mine = audienceApprovalOf({ approval: "a2", waiting_on: "u1", can_answer: true });
    const reject = { approval_decide: new ProtocolError("forbidden", "no") };
    const fixture = renderDialog({
      tasks: [task],
      approvals: [mine],
      reject,
      waitOn: (name) => (name === "approval_decide" ? pending.promise : undefined),
    });
    await waitFor(() => expect(element(fixture.view, ".approval__actions")).toBeTruthy());
    const allow = [...document.querySelectorAll<HTMLButtonElement>(".approval button")].find(
      (button) => button.textContent?.trim() === t("chat.approval.allowOnce"),
    );
    if (!allow) throw new Error("no allow button");
    flush(() => fireEvent.click(allow));
    flush(() => fireEvent.click(allow));
    expect(called(fixture.command, "approval_decide")).toHaveLength(1);
    pending.resolve();
    await waitFor(() => expect(element(fixture.view, ".task-dialog__error")).toBeTruthy());
    expect(called(fixture.command, "approval_decide")).toEqual([
      { approval: "a2", allow: true, lasting: false },
    ]);
    expect(element(fixture.view, ".approval__actions")).toBeTruthy();
    fixture.view.unmount();

    // Another client's decision reaches the waiting Card through the map.
    const [decisions, setDecisions] = createSignal<Record<string, { decided: boolean }>>({});
    const merged = renderDialog({
      tasks: [task],
      approvals: [mine],
      approvalDecisions: () => decisions(),
    });
    await waitFor(() => expect(element(merged.view, ".approval__actions")).toBeTruthy());
    flush(() => setDecisions({ a2: { decided: true } }));
    await waitFor(() =>
      expect(element(merged.view, ".approval__outcome").textContent).toContain(
        t("approval.outcome.allowed"),
      ),
    );
    expect(document.querySelector(".approval__actions")).toBeNull();
  });

  it("answers a waiting Question with the chosen option and opens Approvals settings from an Approval card", async () => {
    const fixture = renderDialog({
      tasks: [taskOf({ state: "blocked", active_run: "r1" })],
      approvals: [approvalOf({ approval: "a-full" })],
      questions: [questionOf({ message: "m-q" })],
      messages: [
        messageOf("m1", "Prep launch"),
        messageOf("m-q", "Which environment?", {
          author: { kind: "bot", id: "b1" },
          card: { kind: "question", question: "q1" } as unknown as Card,
        }),
      ],
    });
    await waitFor(() =>
      expect(document.querySelectorAll(".task-dialog .approval").length).toBeGreaterThan(0),
    );
    const manage = [
      ...document.querySelectorAll<HTMLButtonElement>(".task-dialog .approval button"),
    ].find((button) => button.getAttribute("aria-label") === t("approval.manageSettings"));
    if (!manage) throw new Error("no Approval settings button");
    flush(() => fireEvent.click(manage));
    expect(fixture.onOpenApprovalsSettings).toHaveBeenCalledTimes(1);

    await waitFor(() =>
      expect(document.querySelectorAll(".task-dialog .question__option")).toHaveLength(2),
    );
    const staging = [...document.querySelectorAll<HTMLButtonElement>(".question__option")].find(
      (button) => button.textContent?.includes("Staging"),
    );
    if (!staging) throw new Error("no Staging option");
    flush(() => fireEvent.click(staging));
    const send = [...document.querySelectorAll<HTMLButtonElement>(".question__form button")].find(
      (button) => button.type === "submit",
    );
    if (!send) throw new Error("no Question send button");
    flush(() => fireEvent.click(send));
    await waitFor(() =>
      expect(called(fixture.command, "question_decide")).toEqual([
        {
          question: "q1",
          decision: { kind: "answered", text: "Staging", option: 0 },
        },
      ]),
    );
  });

  it("lists prerequisites and dependents as links into one internal trail and restores draft, scroll, and focus", async () => {
    const pre = taskOf({
      task: "t0",
      thread: "m0",
      root_message: "m0",
      state: "canceled",
      assignee: "b1",
    });
    const next = taskOf({
      task: "t2",
      thread: "m2",
      root_message: "m2",
      needs: ["t1"],
      assignee: null,
    });
    const root = taskOf({ needs: ["t0"], tags: [] });
    const messagesByThread: Record<string, Message[]> = {
      m1: [messageOf("m1", "Print hello")],
      m0: [messageOf("m0", "Prepare outline")],
      m2: [messageOf("m2", "Review notes")],
    };
    const fixture = renderDialog({
      tasks: [pre, root, next],
      titles: { m1: "Print hello", m0: "Prepare outline", m2: "Review notes" },
      messages: (args) => messagesByThread[String(args.thread)] ?? [],
    });
    const preLink = await waitFor(() => {
      const link = element<HTMLButtonElement>(
        fixture.view,
        '.task-dialog__task-link[data-task-id="t0"]',
      );
      expect(link.textContent).toContain("Prepare outline");
      return link;
    });
    expect(called(fixture.command, "group_threads_list")).toContainEqual({
      group: "board1",
      threads: ["m0", "m1", "m2"],
    });
    expect(preLink.textContent).toContain(t("task.state.canceled"));
    expect(preLink.textContent).toContain("Scout");
    expect(
      element(fixture.view, '.task-dialog__task-link[data-task-id="t2"]').textContent,
    ).toContain("Review notes");
    expect(element(fixture.view, '.task-dialog__deps-group[data-deps="dependents"]')).toBeTruthy();

    const input = element<HTMLTextAreaElement>(fixture.view, "textarea.task-dialog__input");
    flush(() => fireEvent.input(input, { target: { value: "draft for the root" } }));
    const scroll = element<HTMLElement>(fixture.view, ".task-dialog__scroll");
    Object.defineProperty(scroll, "scrollTop", { writable: true, configurable: true, value: 120 });
    flush(() => fireEvent.click(preLink));
    await waitFor(() =>
      expect(element(fixture.view, ".task-dialog__title").textContent).toBe("Prepare outline"),
    );
    expect(element<HTMLElement>(fixture.view, ".task-dialog").dataset.task).toBe("t0");
    expect(document.querySelectorAll(".task-dialog").length).toBe(1);
    expect(element<HTMLButtonElement>(fixture.view, ".task-dialog__back")).toBeTruthy();
    await waitFor(() => expect(input.value).toBe(""));
    flush(() => fireEvent.input(input, { target: { value: "draft for the prerequisite" } }));

    flush(() => fireEvent.click(element<HTMLButtonElement>(fixture.view, ".task-dialog__back")));
    await waitFor(() =>
      expect(element(fixture.view, ".task-dialog__title").textContent).toBe("Print hello"),
    );
    expect(element<HTMLElement>(fixture.view, ".task-dialog").dataset.task).toBe("t1");
    await waitFor(() => expect(input.value).toBe("draft for the root"));
    await waitFor(() => {
      const active = document.activeElement;
      expect(active instanceof HTMLElement).toBe(true);
      expect((active as HTMLElement).dataset.taskId).toBe("t0");
      expect((active as HTMLElement).classList.contains("task-dialog__task-link")).toBe(true);
    });
    expect(scroll.scrollTop).toBe(120);
  });

  it("does not let the root focus Message steal focus again after returning from a related Task", async () => {
    const related = taskOf({
      task: "t2",
      thread: "m2",
      root_message: "m2",
      state: "canceled",
      assignee: "b1",
    });
    const root = taskOf({ task: "t1", thread: "m1", root_message: "m1", needs: ["t2"], tags: [] });
    const messagesByThread: Record<string, Message[]> = {
      m1: [messageOf("m1", "Root message"), messageOf("m-focus", "Focus me")],
      m2: [messageOf("m2", "Related task")],
    };
    const fixture = renderDialog({
      tasks: [related, root],
      titles: { m1: "Root task", m2: "Related task" },
      messages: (args) => messagesByThread[String(args.thread)] ?? [],
      focusMessage: "m-focus",
    });
    await waitFor(() =>
      expect(document.activeElement?.getAttribute("data-message")).toBe("m-focus"),
    );
    const link = await waitFor(() => {
      const found = document.querySelector<HTMLButtonElement>('[data-task-id="t2"]');
      if (!found) throw new Error("no related task link");
      return found;
    });
    flush(() => fireEvent.click(link));
    await waitFor(() => expect(screen.getByRole("heading", { name: "Related task" })).toBeTruthy());
    flush(() => fireEvent.click(screen.getByRole("button", { name: "Back to Root task" })));
    await waitFor(() => expect(screen.getByRole("heading", { name: "Root task" })).toBeTruthy());
    await waitFor(() => {
      const active = document.activeElement;
      expect(active?.getAttribute("data-task-id")).toBe("t2");
      expect(active?.getAttribute("data-message")).not.toBe("m-focus");
    });
  });

  it("explains unresolved prerequisites honestly", async () => {
    const fixture = renderDialog({ tasks: [taskOf({ needs: ["missing"] })] });
    await waitFor(() =>
      expect(element(fixture.view, ".task-dialog__unresolved-needs").textContent).toContain(
        t("boards.dialog.unresolvedNeeds"),
      ),
    );
  });

  it("opens a deliverable page inside the card and closes the page before the task on Back", async () => {
    const pageMessage = messageOf("m-page", "", {
      author: { kind: "bot", id: "b1" },
      card: { kind: "page", input: { page: "p1", version: 1 } } as unknown as Card,
    });
    const fileMessage = messageOf("m-file", "", {
      author: { kind: "bot", id: "b1" },
      file: "f1",
      files: ["f1"],
    });
    const fixture = renderDialog({
      tasks: [taskOf({ state: "completed" })],
      messages: [messageOf("m1", "Print hello"), pageMessage, fileMessage],
      files: [fileOf("f1", "report.pdf", "application/pdf")],
      pages: { p1: pageOf("p1", "Lesson plan") },
    });
    await waitFor(() =>
      expect(element(fixture.view, '.task-dialog__page-row[data-page="p1"]')).toBeTruthy(),
    );
    expect(element(fixture.view, ".task-dialog__page-row").textContent).toContain("Lesson plan");
    expect(element(fixture.view, ".task-dialog__file .file-card-row")).toBeTruthy();
    expect(element(fixture.view, ".task-dialog__log .page-card")).toBeTruthy();
    expect(fixture.back()).toBe(false);

    const pageRow = element<HTMLButtonElement>(
      fixture.view,
      '.task-dialog__page-row[data-page="p1"]',
    );
    flush(() => fireEvent.click(pageRow));
    await waitFor(() => expect(element(fixture.view, ".task-dialog .page-viewer")).toBeTruthy());
    expect(element(fixture.view, ".task-dialog")).toBeTruthy();
    expect(fixture.back()).toBe(true);
    await waitFor(() => expect(document.querySelector(".task-dialog .page-viewer")).toBeNull());
    expect(element(fixture.view, ".task-dialog")).toBeTruthy();
    await waitFor(() => expect(document.activeElement).toBe(pageRow));

    flush(() => fireEvent.click(pageRow));
    await waitFor(() => expect(element(fixture.view, ".task-dialog .page-viewer")).toBeTruthy());
    flush(() => closeShortcutLayer());
    await waitFor(() => expect(document.querySelector(".task-dialog .page-viewer")).toBeNull());
    expect(element(fixture.view, ".task-dialog")).toBeTruthy();
  });

  it("opens the source only from the More menu and closes on x, Escape, backdrop, and system Back", async () => {
    const fixture = renderDialog();
    await waitFor(() => expect(element(fixture.view, ".task-dialog__more")).toBeTruthy());
    flush(() => fireEvent.click(element<HTMLButtonElement>(fixture.view, ".task-dialog__more")));
    await waitFor(() => expect(document.querySelector(".task-dialog__menu")).toBeTruthy());
    const actions = [
      ...document.querySelectorAll<HTMLButtonElement>(".task-dialog__menu [data-task-action]"),
    ].map((item) => item.dataset.taskAction);
    expect(actions).toContain("open-source");
    expect(actions).toContain("edit");
    expect(actions).toContain("cancel");
    expect(actions).not.toContain("reopen");
    const sourceItem = document.querySelector<HTMLButtonElement>(
      '.task-dialog__menu [data-task-action="open-source"]',
    );
    if (!sourceItem) throw new Error("no open-source action");
    expect(sourceItem.textContent).toContain(t("boards.dialog.viewInBoard"));
    flush(() => fireEvent.click(sourceItem));
    expect(fixture.onOpenSource).toHaveBeenCalledWith({
      kind: "board",
      container: "board1",
      task: "t1",
      thread: "m1",
    });
    expect(fixture.onClose).not.toHaveBeenCalled();
    expect(element(fixture.view, ".task-dialog")).toBeTruthy();

    // Escape closes the open menu first, then the card.
    flush(() => fireEvent.click(element<HTMLButtonElement>(fixture.view, ".task-dialog__more")));
    await waitFor(() => expect(document.querySelector(".task-dialog__menu")).toBeTruthy());
    flush(() => closeShortcutLayer());
    await waitFor(() => expect(document.querySelector(".task-dialog__menu")).toBeNull());
    expect(fixture.onClose).not.toHaveBeenCalled();
    flush(() => closeShortcutLayer());
    expect(fixture.onClose).toHaveBeenCalledTimes(1);
    expect(fixture.back()).toBe(false);
    fixture.view.unmount();

    // A backdrop press with a menu open closes only the menu.
    const backdrop = renderDialog();
    await waitFor(() => expect(element(backdrop.view, ".task-dialog__more")).toBeTruthy());
    flush(() => fireEvent.click(element<HTMLButtonElement>(backdrop.view, ".task-dialog__more")));
    await waitFor(() => expect(document.querySelector(".task-dialog__menu")).toBeTruthy());
    const layer = element<HTMLElement>(backdrop.view, ".task-dialog-layer");
    flush(() => fireEvent.pointerDown(layer));
    await waitFor(() => expect(document.querySelector(".task-dialog__menu")).toBeNull());
    expect(backdrop.onClose).not.toHaveBeenCalled();
    flush(() => fireEvent.pointerDown(layer));
    expect(backdrop.onClose).toHaveBeenCalledTimes(1);
    backdrop.view.unmount();

    const close = renderDialog();
    await waitFor(() => expect(element(close.view, ".task-dialog")).toBeTruthy());
    flush(() => fireEvent.click(element<HTMLButtonElement>(close.view, ".task-dialog__close")));
    expect(close.onClose).toHaveBeenCalledTimes(1);
  });

  it("keeps edit/stop/cancel/reopen actions within the reader's authority", async () => {
    const readBoard: BoardView = {
      ...board,
      members: [{ member: { kind: "user", id: "u1" }, role: "read" }],
    };
    const readOnly = renderDialog({ board: readBoard, tasks: [taskOf()] });
    await waitFor(() => expect(element(readOnly.view, ".task-dialog__readonly")).toBeTruthy());
    expect(element(readOnly.view, ".task-dialog__readonly").textContent).toContain(
      t("boards.threadReadOnly"),
    );
    expect(document.querySelector(".task-dialog__composer")).toBeNull();
    expect(document.querySelector("textarea.task-dialog__input")).toBeNull();
    flush(() => fireEvent.click(element<HTMLButtonElement>(readOnly.view, ".task-dialog__more")));
    await waitFor(() => expect(document.querySelector(".task-dialog__menu")).toBeTruthy());
    expect(
      [
        ...document.querySelectorAll<HTMLButtonElement>(".task-dialog__menu [data-task-action]"),
      ].map((item) => item.dataset.taskAction),
    ).toEqual(["copy-link", "open-source"]);
    readOnly.view.unmount();

    const archived = renderDialog({
      board: { ...board, archived: true, owner: "u1" },
      tasks: [taskOf({ state: "failed" })],
    });
    await waitFor(() => expect(element(archived.view, ".task-dialog__readonly")).toBeTruthy());
    expect(element(archived.view, ".task-dialog__readonly").textContent).toContain(
      t("boards.threadArchived"),
    );
    flush(() => fireEvent.click(element<HTMLButtonElement>(archived.view, ".task-dialog__more")));
    await waitFor(() => expect(document.querySelector(".task-dialog__menu")).toBeTruthy());
    expect(
      [
        ...document.querySelectorAll<HTMLButtonElement>(".task-dialog__menu [data-task-action]"),
      ].map((item) => item.dataset.taskAction),
    ).toEqual(["copy-link", "open-source"]);
    archived.view.unmount();

    const failed = renderDialog({
      tasks: [taskOf({ state: "failed" })],
    });
    await waitFor(() => expect(element(failed.view, ".task-dialog__more")).toBeTruthy());
    flush(() => fireEvent.click(element<HTMLButtonElement>(failed.view, ".task-dialog__more")));
    await waitFor(() => expect(document.querySelector(".task-dialog__menu")).toBeTruthy());
    expect(
      [
        ...document.querySelectorAll<HTMLButtonElement>(".task-dialog__menu [data-task-action]"),
      ].map((item) => item.dataset.taskAction),
    ).toContain("retry");
    const retry = document.querySelector<HTMLButtonElement>(
      '.task-dialog__menu [data-task-action="retry"]',
    );
    if (!retry) throw new Error("no retry action");
    flush(() => fireEvent.click(retry));
    await waitFor(() => expect(called(failed.command, "task_reopen")).toEqual([{ task: "t1" }]));
    expect(failed.onTaskChanged).toHaveBeenCalled();
    failed.view.unmount();

    const cancelling = renderDialog({
      tasks: [taskOf({ state: "claimed", active_run: "r1" })],
    });
    await waitFor(() => expect(element(cancelling.view, ".task-dialog__more")).toBeTruthy());
    flush(() => fireEvent.click(element<HTMLButtonElement>(cancelling.view, ".task-dialog__more")));
    await waitFor(() => expect(document.querySelector(".task-dialog__menu")).toBeTruthy());
    const stop = document.querySelector<HTMLButtonElement>(
      '.task-dialog__menu [data-task-action="stop"]',
    );
    if (!stop) throw new Error("no stop action");
    flush(() => fireEvent.click(stop));
    await waitFor(() => expect(called(cancelling.command, "run_stop")).toEqual([{ run: "r1" }]));

    flush(() => fireEvent.click(element<HTMLButtonElement>(cancelling.view, ".task-dialog__more")));
    await waitFor(() => expect(document.querySelector(".task-dialog__menu")).toBeTruthy());
    const cancel = document.querySelector<HTMLButtonElement>(
      '.task-dialog__menu [data-task-action="cancel"]',
    );
    if (!cancel) throw new Error("no cancel action");
    flush(() => fireEvent.click(cancel));
    await waitFor(() =>
      expect(element(cancelling.view, ".task-dialog__confirm .inline-confirm")).toBeTruthy(),
    );
    const confirm = element<HTMLButtonElement>(
      cancelling.view,
      ".task-dialog__confirm .btn--danger",
    );
    flush(() => fireEvent.click(confirm));
    await waitFor(() =>
      expect(called(cancelling.command, "task_cancel")).toEqual([{ task: "t1" }]),
    );
    expect(cancelling.onTaskChanged).toHaveBeenCalled();
  });

  it("hides the deferred wake bar for an archived container or task", async () => {
    const wake = deferredWake({ reason: "Check release CI" });
    const active = renderDialog({ deferredWakes: [wake] });
    expect(await screen.findByText("Check release CI")).toBeTruthy();
    expect(screen.getByRole("status", { name: t("chat.deferredWake.title") })).toBeTruthy();
    active.view.unmount();

    const archivedBoard = renderDialog({
      board: { ...board, archived: true, owner: "u1" },
      deferredWakes: [wake],
    });
    await screen.findByRole("heading", { level: 1 });
    await Promise.resolve();
    expect(screen.queryByRole("status", { name: t("chat.deferredWake.title") })).toBeNull();
    archivedBoard.view.unmount();

    const archivedTask = renderDialog({
      tasks: [taskOf({ archived_at: "2026-01-02T00:00:00.000Z" })],
      deferredWakes: [wake],
    });
    await screen.findByRole("heading", { level: 1 });
    await Promise.resolve();
    expect(screen.queryByRole("status", { name: t("chat.deferredWake.title") })).toBeNull();
  });

  it("shows a recoverable error for a missing container and a failed read, and retries", async () => {
    const missing = renderDialog({
      board: null,
      boards: [],
      initialTask: null,
      initialTitle: null,
    });
    await waitFor(() => expect(element(missing.view, ".task-dialog__error-state")).toBeTruthy());
    expect(element(missing.view, ".task-dialog__title").textContent).toBe(
      t("boards.dialog.unavailableTitle"),
    );
    expect(document.querySelector(".task-dialog__source-name")).toBeNull();
    expect(element(missing.view, ".task-dialog__error-text").textContent).toContain(
      t("boards.dialog.unavailable"),
    );
    expect(document.querySelector(".task-dialog__composer")).toBeNull();
    expect(element(missing.view, ".task-dialog__retry")).toBeTruthy();
    missing.view.unmount();

    const reject: Record<string, unknown> = { task_show: new ProtocolError("forbidden", "no") };
    const failed = renderDialog({ reject, initialTask: null, initialTitle: null });
    await waitFor(() => expect(element(failed.view, ".task-dialog__error-state")).toBeTruthy());
    expect(element(failed.view, ".task-dialog__title").textContent).toBe(
      t("boards.dialog.unavailableTitle"),
    );
    expect(document.querySelector(".task-dialog__source-name")).toBeNull();
    expect(element(failed.view, ".task-dialog__error-text").textContent).toContain(
      t("error.permission"),
    );
    expect(document.querySelector(".task-dialog__composer")).toBeNull();
    delete reject.task_show;
    flush(() => fireEvent.click(element<HTMLButtonElement>(failed.view, ".task-dialog__retry")));
    await waitFor(() =>
      expect(element(failed.view, ".task-dialog__title").textContent).toBe("Print hello"),
    );
    await waitFor(() =>
      expect(element(failed.view, ".task-dialog__source-name").textContent).toBe("Launch Board"),
    );
    await waitFor(() => expect(element(failed.view, ".task-dialog__composer")).toBeTruthy());
    failed.view.unmount();

    const threadReject: Record<string, unknown> = {
      conversation_read: new ProtocolError("unavailable", "try again"),
    };
    const threadFailed = renderDialog({
      reject: threadReject,
      tasks: [taskOf({ state: "completed" })],
    });
    await waitFor(() =>
      expect(element(threadFailed.view, ".task-dialog__scroll .task-dialog__error")).toBeTruthy(),
    );
    delete threadReject.conversation_read;
    flush(() =>
      fireEvent.click(
        element<HTMLButtonElement>(
          threadFailed.view,
          ".task-dialog__scroll .task-dialog__error .task-dialog__retry",
        ),
      ),
    );
    await waitFor(() => expect(element(threadFailed.view, ".task-dialog__message")).toBeTruthy());
  });

  it("verifies an unknown container through board_show when board_list is unavailable and uses the resolved Board target", async () => {
    const boardGate = deferred();
    const fixture = renderDialog({
      target: { kind: "group", container: "board1", task: "t1", thread: "m1" },
      board: null,
      boards: [],
      boardShow: board,
      tasks: [taskOf({ state: "completed" })],
      waitOn: (name) => (name === "board_show" ? boardGate.promise : undefined),
    });
    await waitFor(() => expect(element(fixture.view, ".task-dialog__loading")).toBeTruthy());
    expect(document.querySelector(".task-dialog__error-state")).toBeNull();
    expect(document.querySelector(".task-dialog__source-name")).toBeNull();
    expect(document.querySelector(".task-dialog__composer")).toBeNull();
    boardGate.resolve();
    await waitFor(() =>
      expect(element(fixture.view, ".task-dialog__source-name").textContent).toBe("Launch Board"),
    );
    await waitFor(() =>
      expect(element(fixture.view, ".task-dialog__title").textContent).toBe("Print hello"),
    );
    await waitFor(() => expect(element(fixture.view, ".task-dialog__message")).toBeTruthy());
    await waitFor(() => expect(element(fixture.view, ".task-dialog__composer")).toBeTruthy());
    expect(document.querySelector(".task-dialog__error-state")).toBeNull();
    expect(element(fixture.view, ".task-dialog").getAttribute("data-source-kind")).toBe("board");
    expect(element(fixture.view, ".task-dialog__source").getAttribute("data-source-kind")).toBe(
      "board",
    );
    expect(called(fixture.command, "board_show")).toEqual([{ board: "board1" }]);
    expect(called(fixture.command, "task_list")).toEqual([{ board: "board1" }]);
    expect(called(fixture.command, "group_threads_list")).toEqual([
      { group: "board1", threads: ["m1"] },
    ]);
    expect(called(fixture.command, "file_list")).toEqual([{ chat: "board1" }]);
    expect(called(fixture.command, "conversation_read")[0]).toEqual({
      conversation: "board1",
      thread: "m1",
      limit: 50,
    });

    flush(() => fireEvent.click(element<HTMLButtonElement>(fixture.view, ".task-dialog__more")));
    await waitFor(() => expect(document.querySelector(".task-dialog__menu")).toBeTruthy());
    const sourceItem = document.querySelector<HTMLButtonElement>(
      '.task-dialog__menu [data-task-action="open-source"]',
    );
    if (!sourceItem) throw new Error("no open-source action");
    expect(sourceItem.textContent).toContain(t("boards.dialog.viewInBoard"));
    flush(() => fireEvent.click(sourceItem));
    expect(fixture.onOpenSource).toHaveBeenCalledWith({
      kind: "board",
      container: "board1",
      task: "t1",
      thread: "m1",
    });
  });

  it("recovers when the Board list arrives late even while board_show keeps failing", async () => {
    const [liveBoards, setLiveBoards] = createSignal<BoardView[]>([]);
    const reject: Record<string, unknown> = {
      board_show: new ProtocolError("not_found", "no such Board"),
    };
    const command = vi.fn(async (name: string, _args?: Record<string, unknown>) => {
      if (Object.hasOwn(reject, name)) throw reject[name];
      switch (name) {
        case "task_show":
          return taskOf({ state: "completed" });
        case "task_list":
          return [taskOf({ state: "completed" })];
        case "group_threads_list":
        case "file_list":
        case "approval_list":
        case "question_list":
          return [];
        case "conversation_read":
          return { messages: [messageOf("m1", "Print hello")], has_more: false };
        default:
          return null;
      }
    });
    const view = render(() => (
      <TaskDialog
        target={{ kind: "group", container: "board1", task: "t1", thread: "m1" }}
        initialTask={taskOf({ state: "completed" })}
        initialTitle="Print hello"
        account={account}
        boards={liveBoards()}
        groups={[]}
        users={[userOf(account), userOf(other)]}
        bots={[botOf()]}
        computers={computers}
        credentials={[]}
        vaultEntries={[]}
        commands={{ command } as unknown as Commands}
        events={() => 0}
        pageEvents={0}
        onVaultChanged={vi.fn()}
        onOpenBotChat={vi.fn()}
        onOpenSource={vi.fn()}
        onClose={vi.fn()}
        outsideFilter={() => true}
      />
    ));
    await waitFor(() => expect(element(view, ".task-dialog__error-state")).toBeTruthy());
    expect(element(view, ".task-dialog__title").textContent).toBe(
      t("boards.dialog.unavailableTitle"),
    );
    expect(document.querySelector(".task-dialog__source-name")).toBeNull();
    expect(document.querySelector(".task-dialog__message")).toBeNull();
    expect(document.querySelector("[data-outside-filter]")).toBeNull();
    const before = command.mock.calls.filter(([name]) => name === "board_show").length;
    expect(before).toBeGreaterThan(0);

    flush(() => setLiveBoards([board]));
    await waitFor(() =>
      expect(element(view, ".task-dialog__source-name").textContent).toBe("Launch Board"),
    );
    await waitFor(() =>
      expect(element(view, ".task-dialog__title").textContent).toBe("Print hello"),
    );
    await waitFor(() => expect(element(view, ".task-dialog__message")).toBeTruthy());
    await waitFor(() => expect(element(view, "[data-outside-filter]")).toBeTruthy());
    expect(document.querySelector(".task-dialog__error-state")).toBeNull();
    expect(element(view, ".task-dialog").getAttribute("data-source-kind")).toBe("board");
    const after = command.mock.calls.filter(([name]) => name === "board_show").length;
    expect(after).toBe(before);
    expect(command.mock.calls.filter(([name]) => name === "task_list").at(-1)?.[1]).toEqual({
      board: "board1",
    });
  });

  it("re-verifies an unknown container on Retry and keeps neutral chrome until the read succeeds", async () => {
    const reject: Record<string, unknown> = {
      board_show: new ProtocolError("not_found", "no such Board"),
    };
    const fixture = renderDialog({
      target: { kind: "group", container: "board1", task: "t1", thread: "m1" },
      board: null,
      boards: [],
      boardShow: board,
      reject,
      tasks: [taskOf({ state: "completed" })],
      outsideFilter: () => true,
    });
    await waitFor(() => expect(element(fixture.view, ".task-dialog__error-state")).toBeTruthy());
    expect(element(fixture.view, ".task-dialog__title").textContent).toBe(
      t("boards.dialog.unavailableTitle"),
    );
    expect(document.querySelector(".task-dialog__source-name")).toBeNull();
    expect(document.querySelector(".task-dialog__composer")).toBeNull();
    expect(document.querySelector(".task-dialog__message")).toBeNull();
    expect(document.querySelector("[data-outside-filter]")).toBeNull();
    expect(called(fixture.command, "board_show")).toHaveLength(1);

    delete reject.board_show;
    flush(() => fireEvent.click(element<HTMLButtonElement>(fixture.view, ".task-dialog__retry")));
    await waitFor(() => expect(document.querySelector(".task-dialog__error-state")).toBeNull());
    await waitFor(() =>
      expect(element(fixture.view, ".task-dialog__source-name").textContent).toBe("Launch Board"),
    );
    await waitFor(() =>
      expect(element(fixture.view, ".task-dialog__title").textContent).toBe("Print hello"),
    );
    await waitFor(() => expect(element(fixture.view, ".task-dialog__message")).toBeTruthy());
    await waitFor(() => expect(element(fixture.view, "[data-outside-filter]")).toBeTruthy());
    const shows = called(fixture.command, "board_show");
    expect(shows.length).toBeGreaterThanOrEqual(2);
    expect(shows.at(-1)).toEqual({ board: "board1" });
    expect(element(fixture.view, ".task-dialog").getAttribute("data-source-kind")).toBe("board");
    expect(called(fixture.command, "task_list").at(-1)).toEqual({ board: "board1" });
  });

  it("shows a recoverable error when the related Task list fails", async () => {
    const reject: Record<string, unknown> = { task_list: new ProtocolError("unavailable", "try") };
    const fixture = renderDialog({
      tasks: [taskOf({ needs: ["t0"] }), taskOf({ task: "t0", thread: "m0", root_message: "m0" })],
      titles: { m1: "Print hello", m0: "Prepare outline" },
      reject,
    });
    await waitFor(() =>
      expect(element(fixture.view, ".task-dialog__dependencies .task-dialog__error")).toBeTruthy(),
    );
    delete reject.task_list;
    flush(() =>
      fireEvent.click(
        element<HTMLButtonElement>(fixture.view, ".task-dialog__dependencies .task-dialog__retry"),
      ),
    );
    await waitFor(() =>
      expect(element(fixture.view, '.task-dialog__task-link[data-task-id="t0"]')).toBeTruthy(),
    );
  });

  it("re-reads the Task on events and drops late responses from another Task", async () => {
    const [events, setEvents] = createSignal(0);
    const tasks = [
      taskOf({ state: "ready" }),
      taskOf({ task: "t0", thread: "m0", root_message: "m0" }),
    ];
    const fixture = renderDialog({
      tasks,
      titles: { m1: "Print hello", m0: "Prepare outline" },
      events: () => events(),
      messages: (args) =>
        args.thread === "m0"
          ? [messageOf("m0", "secret from the prerequisite", { chat: "board1" })]
          : [
              messageOf("m1", "Print hello"),
              messageOf("m1-reply", "Working on it", {
                author: { kind: "bot", id: "b1" },
              }),
            ],
    });
    await waitFor(() => expect(element(fixture.view, ".task-dialog__message")).toBeTruthy());
    expect(element(fixture.view, ".task-dialog__byline").textContent).toContain(
      t("task.state.ready"),
    );
    tasks[0] = taskOf({ state: "claimed", claimed_by: "b1", active_run: "r1" });
    flush(() => setEvents(1));
    await waitFor(() =>
      expect(element(fixture.view, ".task-dialog__byline").textContent).toContain(
        t("group.directory.working"),
      ),
    );
    fixture.view.unmount();

    // Follow a related Task whose read is slow, return at once, and let the old
    // response land: it must not replace the Task now on screen.
    const slow = deferred();
    const race = renderDialog({
      tasks: [taskOf({ needs: ["t0"] }), taskOf({ task: "t0", thread: "m0", root_message: "m0" })],
      titles: { m1: "Print hello", m0: "Prepare outline" },
      messages: (args) =>
        args.thread === "m0"
          ? [messageOf("m0", "secret from the prerequisite", { chat: "board1" })]
          : [
              messageOf("m1", "Print hello"),
              messageOf("m1-reply", "Working on it", {
                author: { kind: "bot", id: "b1" },
              }),
            ],
      waitOn: (name, args) =>
        name === "conversation_read" && args.thread === "m0" ? slow.promise : undefined,
    });
    await waitFor(() =>
      expect(element(race.view, '.task-dialog__task-link[data-task-id="t0"]')).toBeTruthy(),
    );
    flush(() =>
      fireEvent.click(
        element<HTMLButtonElement>(race.view, '.task-dialog__task-link[data-task-id="t0"]'),
      ),
    );
    await waitFor(() => expect(element(race.view, ".task-dialog__back")).toBeTruthy());
    flush(() => fireEvent.click(element<HTMLButtonElement>(race.view, ".task-dialog__back")));
    await waitFor(() =>
      expect(element(race.view, ".task-dialog__title").textContent).toBe("Print hello"),
    );
    slow.resolve();
    await waitFor(() => expect(element(race.view, ".task-dialog__message")).toBeTruthy());
    expect(document.body.textContent).not.toContain("secret from the prerequisite");
    expect(element(race.view, ".task-dialog__title").textContent).toBe("Print hello");
  });

  it("isolates reply drafts by Thread and never lets a late receipt clear another Task's input", async () => {
    const sendGate = deferred();
    const fixture = renderDialog({
      tasks: [taskOf({ needs: ["t0"] }), taskOf({ task: "t0", thread: "m0", root_message: "m0" })],
      titles: { m1: "Print hello", m0: "Prepare outline" },
      messages: (args) =>
        args.thread === "m0"
          ? [messageOf("m0", "Prepare outline")]
          : [messageOf("m1", "Print hello")],
      waitOn: (name) => (name === "message_send" ? sendGate.promise : undefined),
    });
    await waitFor(() =>
      expect(element(fixture.view, '.task-dialog__task-link[data-task-id="t0"]')).toBeTruthy(),
    );
    const input = element<HTMLTextAreaElement>(fixture.view, "textarea.task-dialog__input");
    flush(() => fireEvent.input(input, { target: { value: "note for the root" } }));
    flush(() =>
      fireEvent.click(element<HTMLButtonElement>(fixture.view, "button.task-dialog__send")),
    );
    await waitFor(() =>
      expect(called(fixture.command, "message_send")).toEqual([
        { chat: "board1", text: "note for the root", reply_to: "m1", locale: "en-US" },
      ]),
    );
    flush(() =>
      fireEvent.click(
        element<HTMLButtonElement>(fixture.view, '.task-dialog__task-link[data-task-id="t0"]'),
      ),
    );
    await waitFor(() =>
      expect(element(fixture.view, ".task-dialog__title").textContent).toBe("Prepare outline"),
    );
    await waitFor(() => expect(input.value).toBe(""));
    flush(() => fireEvent.input(input, { target: { value: "note for the prerequisite" } }));
    sendGate.resolve();
    await waitFor(() => expect(fixture.onTaskChanged).toHaveBeenCalled());
    expect(fixture.onTaskChanged).toHaveBeenCalledWith({
      kind: "board",
      container: "board1",
      task: "t1",
      thread: "m1",
    });
    await waitFor(() => expect(input.value).toBe("note for the prerequisite"));
    flush(() => fireEvent.click(element<HTMLButtonElement>(fixture.view, ".task-dialog__back")));
    await waitFor(() =>
      expect(element(fixture.view, ".task-dialog__title").textContent).toBe("Print hello"),
    );
    await waitFor(() => expect(input.value).toBe(""));
  });

  it("keeps the reply text and shows a retryable error when sending fails", async () => {
    const reject: Record<string, unknown> = {
      message_send: new ProtocolError("closed", "network"),
    };
    const fixture = renderDialog({ reject });
    await waitFor(() => expect(element(fixture.view, "textarea.task-dialog__input")).toBeTruthy());
    const input = element<HTMLTextAreaElement>(fixture.view, "textarea.task-dialog__input");
    flush(() => fireEvent.input(input, { target: { value: "keep this draft" } }));
    flush(() =>
      fireEvent.click(element<HTMLButtonElement>(fixture.view, "button.task-dialog__send")),
    );
    await waitFor(() => expect(element(fixture.view, ".task-dialog__send-error")).toBeTruthy());
    expect(input.value).toBe("keep this draft");
    delete reject.message_send;
    flush(() =>
      fireEvent.click(element<HTMLButtonElement>(fixture.view, "button.task-dialog__send")),
    );
    await waitFor(() => expect(input.value).toBe(""));
    expect(called(fixture.command, "message_send")).toHaveLength(2);
  });

  it("uses Group authority and the Group conversation for a Group Task", async () => {
    const groupTask = taskOf({ group: "g1", owner: "u1" });
    const groupTarget: TaskTarget = {
      kind: "group",
      container: "g1",
      task: "t1",
      thread: "m1",
    };
    const fixture = renderDialog({
      target: groupTarget,
      board: null,
      boards: [],
      groups: [group],
      tasks: [groupTask],
      titles: { m1: "Group task" },
      initialTitle: "Group task",
      messages: [
        messageOf("m1", "First post", { chat: "g1" }),
        messageOf("m2", "Done", {
          chat: "g1",
          author: { kind: "bot", id: "b1" },
        }),
      ],
    });
    await waitFor(() => expect(element(fixture.view, ".task-dialog__discussion")).toBeTruthy());
    expect(element(fixture.view, ".task-dialog__source").textContent).toContain("Design");
    expect(element<HTMLElement>(fixture.view, ".task-dialog__source").dataset.sourceKind).toBe(
      "group",
    );
    expect(document.querySelectorAll(".task-dialog__message")).toHaveLength(2);
    expect(called(fixture.command, "task_list")).toEqual([{ group: "g1" }]);
    expect(called(fixture.command, "group_threads_list")).toEqual([
      { group: "g1", threads: ["m1"] },
    ]);
    expect(called(fixture.command, "file_list")).toEqual([{ chat: "g1" }]);
    expect(called(fixture.command, "conversation_read")).toEqual([
      { conversation: "g1", thread: "m1", limit: 50 },
    ]);
    expect(called(fixture.command, "approval_list")).toEqual([{ chat: "g1" }]);
    expect(called(fixture.command, "question_list")).toEqual([{ conversation: "g1" }]);
    const input = element<HTMLTextAreaElement>(fixture.view, "textarea.task-dialog__input");
    expect(input.getAttribute("placeholder")).toBe(t("group.threads.reply"));
    flush(() => fireEvent.input(input, { target: { value: "a group reply" } }));
    flush(() =>
      fireEvent.click(element<HTMLButtonElement>(fixture.view, "button.task-dialog__send")),
    );
    await waitFor(() =>
      expect(called(fixture.command, "message_send")).toEqual([
        { chat: "g1", text: "a group reply", reply_to: "m1", locale: "en-US" },
      ]),
    );
    expect(fixture.onTaskChanged).toHaveBeenCalledWith(groupTarget);
    flush(() => fireEvent.click(element<HTMLButtonElement>(fixture.view, ".task-dialog__more")));
    await waitFor(() => expect(document.querySelector(".task-dialog__menu")).toBeTruthy());
    const source = document.querySelector<HTMLButtonElement>(
      '.task-dialog__menu [data-task-action="open-source"]',
    );
    if (!source) throw new Error("no open-source action");
    expect(source.textContent).toContain(t("boards.dialog.openGroupThread"));
    flush(() => fireEvent.click(source));
    expect(fixture.onOpenSource).toHaveBeenCalledWith(groupTarget);
  });

  it("keeps an expired outgoing draft read-only and migrates the old Card and File coverage", async () => {
    const expired: Approval = approvalOf({
      tool: "run_skill_script",
      summary: "run_skill_script: email mail-send.sh",
      expired: true,
      outgoing_draft: {
        source: "email",
        kind: "email",
        values: { to: "ada@example.com", subject: "Unsent subject", body: "Unsent body" },
        binding: { flags: { to: "--to", subject: "--subject", body: "--body" } },
      } as Approval["outgoing_draft"],
    });
    const fixture = renderDialog({
      tasks: [taskOf({ state: "blocked" })],
      approvals: [expired],
    });
    await waitFor(() => expect(element(fixture.view, ".outgoing-draft")).toBeTruthy());
    expect(element(fixture.view, ".outgoing-draft").getAttribute("data-draft-state")).toBe(
      "expired",
    );
    expect(
      document.querySelector<HTMLInputElement>('input[name="outgoing_draft_subject"]')?.value,
    ).toBe("Unsent subject");
    expect(
      document.querySelector<HTMLTextAreaElement>('textarea[name="outgoing_draft_body"]')?.value,
    ).toBe("Unsent body");
    expect(document.body.textContent).toContain(t("outgoingDraft.expired"));
    fixture.view.unmount();

    const invitationId = "0190a5b0-0000-7000-8000-000000000010";
    const createdBy = "0190a5b0-0000-7000-8000-000000000011";
    const groupId = "0190a5b0-0000-7000-8000-000000000012";
    vi.spyOn(api, "spaceInvitationStatus").mockResolvedValue({
      id: invitationId,
      created_at: 1,
      expires_at: 2,
      status: "pending",
      label: null,
      max_uses: 1,
      use_count: 0,
      kind: "link",
      can_manage: true,
    } as never);
    const cardMessages: Message[] = [
      messageOf("m-invite", "Here it is.", {
        author: { kind: "bot", id: "b1" },
        card: {
          kind: "invitation",
          input: {
            invitation_id: invitationId,
            created_by: createdBy,
            max_uses: 1,
            expires_at: 1_800_000_000_000_000,
            landing_kind: "group",
            landing_id: groupId,
            landing_title: "Design",
          },
        } as unknown as Card,
      }),
      messageOf("m-action", "Here it is.", {
        author: { kind: "bot", id: "b1" },
        card: {
          kind: "action",
          input: {
            target: { kind: "group", group_id: groupId, open: "members" },
            label: "Open Members",
          },
        } as unknown as Card,
      }),
      messageOf("m-bad", "Here it is.", {
        author: { kind: "bot", id: "b1" },
        card: { kind: "invitation", input: { token: "never-shown" } } as unknown as Card,
      }),
    ];
    const cards = renderDialog({
      tasks: [taskOf({ state: "completed" })],
      messages: [messageOf("m1", "Print hello"), ...cardMessages],
    });
    await waitFor(() => expect(element(cards.view, ".invitation-card")).toBeTruthy());
    await waitFor(() => expect(element(cards.view, ".action-bar")).toBeTruthy());
    await waitFor(() =>
      expect(element(cards.view, ".invitation-card__status").textContent).toBe("Pending"),
    );
    expect(document.body.textContent).toContain("Invite to collaborate in the Group “Design”");
    expect(element(cards.view, ".card-placeholder").textContent).toContain(
      "This card cannot be shown.",
    );
    expect(document.body.textContent).not.toContain("never-shown");
    flush(() => fireEvent.click(element<HTMLButtonElement>(cards.view, ".action-bar button")));
    await waitFor(() =>
      expect(cards.onOpenAction).toHaveBeenCalledWith({
        kind: "group",
        group_id: groupId,
        open: "members",
      }),
    );
    cards.view.unmount();
  });

  it("renders message Files in recorded order", async () => {
    const files = [
      fileOf("i1", "one.png", "image/png"),
      fileOf("i2", "two.png", "image/png"),
      fileOf("a1", "voice.mp3", "audio/mpeg"),
      fileOf("p1", "report.pdf", "application/pdf"),
    ];
    renderDialog({
      tasks: [taskOf({ state: "completed" })],
      files,
      messages: [
        messageOf("m1", "Print hello"),
        messageOf("m-files", "", {
          author: { kind: "bot", id: "b1" },
          file: "i1",
          files: files.map((file) => file.id),
        }),
      ],
    });
    await waitFor(() =>
      expect(document.querySelectorAll(".message-images .message-image")).toHaveLength(2),
    );
    expect(document.querySelector(".message-images")?.getAttribute("data-layout")).toBe("two");
    expect(document.querySelector("audio")?.getAttribute("src")).toBe("/api/files/a1?inline=1");
    expect(document.querySelector(".audio-player")).toBeTruthy();
    expect(document.querySelector(".file-card__open")?.getAttribute("aria-label")).toBe(
      "View PDF report.pdf",
    );
    expect(document.querySelectorAll(".file-card")).toHaveLength(1);
  });

  it("uses the personal waiting copy and hides the redundant owner line in a solo Local view", async () => {
    const readBoard: BoardView = {
      ...board,
      owner: "u2",
      members: [{ member: { kind: "user", id: "u1" }, role: "read" }],
    };
    const approval = audienceApprovalOf({ waiting_on: "u2", can_answer: false });
    const solo = renderDialog({
      board: readBoard,
      tasks: [taskOf({ owner: "u2", state: "blocked" })],
      approvals: [approval],
      soloLocal: true,
    });
    await waitFor(() => expect(element(solo.view, ".task-dialog__requests")).toBeTruthy());
    expect(document.body.textContent).toContain(t("boards.thread.waitingApprovalPersonal"));
    expect(document.body.textContent).not.toContain(t("boards.thread.waitingApproval"));
    expect(document.body.textContent).not.toContain(t("boards.threadOwner", { name: "Linus" }));
    solo.view.unmount();

    const shared = renderDialog({
      board: readBoard,
      tasks: [taskOf({ owner: "u2", state: "blocked" })],
      approvals: [approval],
    });
    await waitFor(() => expect(element(shared.view, ".task-dialog__requests")).toBeTruthy());
    expect(document.body.textContent).toContain(t("boards.thread.waitingApproval"));
    expect(document.body.textContent).not.toContain(t("boards.thread.waitingApprovalPersonal"));
    expect(document.body.textContent).toContain(t("boards.threadOwner", { name: "Linus" }));
  });

  it("opens the edit form from More and closes it before the card on system Back", async () => {
    const fixture = renderDialog();
    await waitFor(() => expect(element(fixture.view, ".task-dialog__more")).toBeTruthy());
    flush(() => fireEvent.click(element<HTMLButtonElement>(fixture.view, ".task-dialog__more")));
    await waitFor(() => expect(document.querySelector(".task-dialog__menu")).toBeTruthy());
    const edit = document.querySelector<HTMLButtonElement>(
      '.task-dialog__menu [data-task-action="edit"]',
    );
    if (!edit) throw new Error("no edit action");
    flush(() => fireEvent.click(edit));
    await waitFor(() => expect(document.querySelector(".task-form")).toBeTruthy());
    expect(fixture.back()).toBe(true);
    await waitFor(() => expect(document.querySelector(".task-form")).toBeNull());
    expect(element(fixture.view, ".task-dialog")).toBeTruthy();
    expect(fixture.onClose).not.toHaveBeenCalled();
  });

  it("shows the next request entry only when it is passed and nothing waits on this Task", async () => {
    const onOpen = vi.fn();
    const fixture = renderDialog({
      tasks: [taskOf({ state: "completed" })],
      nextRequest: { label: "Next request", onOpen },
    });
    await waitFor(() =>
      expect(element(fixture.view, ".task-dialog__next-request").textContent).toContain(
        "Next request",
      ),
    );
    flush(() =>
      fireEvent.click(element<HTMLButtonElement>(fixture.view, ".task-dialog__next-request")),
    );
    expect(onOpen).toHaveBeenCalledTimes(1);
    fixture.view.unmount();

    const waiting = renderDialog({
      tasks: [taskOf({ state: "blocked" })],
      approvals: [audienceApprovalOf({ waiting_on: "u2", can_answer: false })],
      nextRequest: { label: "Next request", onOpen },
    });
    await waitFor(() => expect(element(waiting.view, ".task-dialog__requests")).toBeTruthy());
    expect(waiting.view.container.querySelector(".task-dialog__next-request")).toBeNull();
    expect(document.querySelector(".task-dialog__next-request")).toBeNull();
  });

  it("shows a neutral empty state when the Task has no record yet", async () => {
    const fixture = renderDialog({
      tasks: [taskOf({ state: "completed" })],
      messages: [],
    });
    await waitFor(() =>
      expect(element(fixture.view, ".task-dialog__empty").textContent).toContain(
        t("boards.threadEmpty"),
      ),
    );
    expect(document.querySelector(".task-dialog__log")).toBeNull();
  });

  it("clears the title, source name, note, and content when access is lost and restores them only after a fresh read", async () => {
    const [liveBoards, setLiveBoards] = createSignal<BoardView[]>([board]);
    let restoreGate: Promise<void> | null = null;
    const command = vi.fn(async (name: string) => {
      switch (name) {
        case "task_show":
          if (restoreGate !== null) await restoreGate;
          return taskOf({ state: "completed" });
        case "task_list":
          return [taskOf({ state: "completed" })];
        case "group_threads_list":
          return [
            {
              thread: {
                id: "m1",
                chat: "board1",
                author: { kind: "user", id: "u1" },
                preview: "Print hello",
                created: "2026-01-01T09:00:00.000Z",
                created_seq: "m1",
                reply_count: 0,
                participants: [{ kind: "user", id: "u1" }],
                last_activity: "2026-01-01T09:00:00.000Z",
                last_activity_seq: "m1",
              },
              status: "idle",
              background: [],
            } as unknown as ThreadSummary,
          ];
        case "file_list":
        case "approval_list":
        case "question_list":
          return [];
        case "conversation_read":
          return { messages: [messageOf("m1", "Print hello")], has_more: false };
        default:
          return null;
      }
    });
    const view = render(() => (
      <TaskDialog
        target={{ kind: "board", container: "board1", task: "t1", thread: "m1" }}
        initialTask={null}
        initialTitle="Print hello"
        account={account}
        boards={liveBoards()}
        groups={[]}
        users={[userOf(account), userOf(other)]}
        bots={[botOf()]}
        computers={computers}
        credentials={[]}
        vaultEntries={[]}
        commands={{ command } as unknown as Commands}
        events={() => 0}
        pageEvents={0}
        onVaultChanged={vi.fn()}
        onOpenBotChat={vi.fn()}
        onOpenSource={vi.fn()}
        onClose={vi.fn()}
        outsideFilter={() => true}
      />
    ));
    await waitFor(() =>
      expect(element(view, ".task-dialog__title").textContent).toBe("Print hello"),
    );
    await waitFor(() => expect(element(view, ".task-dialog__message")).toBeTruthy());
    expect(element(view, ".task-dialog__source-name").textContent).toBe("Launch Board");
    await waitFor(() => expect(element(view, "[data-outside-filter]")).toBeTruthy());

    flush(() => setLiveBoards([]));
    await waitFor(() => expect(document.querySelector(".task-dialog__error-state")).toBeTruthy());
    expect(document.querySelector(".task-dialog__composer")).toBeNull();
    expect(document.querySelector(".task-dialog__message")).toBeNull();
    expect(element(view, ".task-dialog__title").textContent).toBe(
      t("boards.dialog.unavailableTitle"),
    );
    expect(document.querySelector(".task-dialog__source-name")).toBeNull();
    expect(document.querySelector("[data-outside-filter]")).toBeNull();

    // Access returns while the fresh read is still pending: the card keeps its
    // neutral error chrome and never re-displays the stale title, source, or note.
    const gate = deferred();
    restoreGate = gate.promise;
    const before = command.mock.calls.filter(([name]) => name === "task_show").length;
    flush(() => setLiveBoards([board]));
    await waitFor(() =>
      expect(command.mock.calls.filter(([name]) => name === "task_show").length).toBeGreaterThan(
        before,
      ),
    );
    expect(element(view, ".task-dialog__title").textContent).toBe(
      t("boards.dialog.unavailableTitle"),
    );
    expect(document.querySelector(".task-dialog__source-name")).toBeNull();
    expect(document.querySelector("[data-outside-filter]")).toBeNull();
    expect(document.querySelector(".task-dialog__message")).toBeNull();

    restoreGate = null;
    gate.resolve();
    await waitFor(() =>
      expect(element(view, ".task-dialog__title").textContent).toBe("Print hello"),
    );
    await waitFor(() =>
      expect(element(view, ".task-dialog__source-name").textContent).toBe("Launch Board"),
    );
    await waitFor(() => expect(element(view, "[data-outside-filter]")).toBeTruthy());
    await waitFor(() => expect(element(view, ".task-dialog__message")).toBeTruthy());
    await waitFor(() => expect(element(view, ".task-dialog__composer")).toBeTruthy());
  });

  it("clears the card on a failed Task re-read and shows neutral chrome until retry succeeds", async () => {
    const [events, setEvents] = createSignal(0);
    const reject: Record<string, unknown> = {};
    const fixture = renderDialog({
      tasks: [taskOf({ state: "completed" })],
      events: () => events(),
      reject,
      outsideFilter: () => true,
    });
    await waitFor(() =>
      expect(element(fixture.view, ".task-dialog__title").textContent).toBe("Print hello"),
    );
    await waitFor(() => expect(element(fixture.view, ".task-dialog__message")).toBeTruthy());
    expect(element(fixture.view, ".task-dialog__source-name").textContent).toBe("Launch Board");
    await waitFor(() => expect(element(fixture.view, "[data-outside-filter]")).toBeTruthy());

    reject.task_show = new ProtocolError("forbidden", "no");
    flush(() => setEvents(1));
    await waitFor(() => expect(document.querySelector(".task-dialog__error-state")).toBeTruthy());
    expect(element(fixture.view, ".task-dialog__title").textContent).toBe(
      t("boards.dialog.unavailableTitle"),
    );
    expect(document.querySelector(".task-dialog__source-name")).toBeNull();
    expect(document.querySelector(".task-dialog__message")).toBeNull();
    expect(document.querySelector(".task-dialog__composer")).toBeNull();
    expect(document.querySelector("[data-outside-filter]")).toBeNull();

    delete reject.task_show;
    flush(() => fireEvent.click(element<HTMLButtonElement>(fixture.view, ".task-dialog__retry")));
    await waitFor(() =>
      expect(element(fixture.view, ".task-dialog__title").textContent).toBe("Print hello"),
    );
    await waitFor(() =>
      expect(element(fixture.view, ".task-dialog__source-name").textContent).toBe("Launch Board"),
    );
    await waitFor(() => expect(element(fixture.view, "[data-outside-filter]")).toBeTruthy());
    await waitFor(() => expect(element(fixture.view, ".task-dialog__message")).toBeTruthy());
  });

  it("shows the out-of-filter note under the hero byline only when the filter excludes the visible Task", async () => {
    const [filtered, setFiltered] = createSignal(true);
    const fixture = renderDialog({
      tasks: [taskOf({ state: "completed" })],
      outsideFilter: (taskId) => taskId === "t1" && filtered(),
    });
    await waitFor(() => expect(element(fixture.view, "[data-outside-filter]")).toBeTruthy());
    const note = element<HTMLElement>(fixture.view, "[data-outside-filter]");
    expect(note.className).toContain("task-dialog__outside-filter");
    expect(note.textContent).toBe("This task isn't in the current filter results");
    expect(note.getAttribute("role")).toBe("note");
    expect(note.closest(".task-dialog__hero")).toBeTruthy();
    expect(note.previousElementSibling?.classList.contains("task-dialog__byline")).toBe(true);
    expect(note.querySelector("use")?.getAttribute("href")).toBe("/sprite.svg#i-filter");

    flush(() => setFiltered(false));
    await waitFor(() => expect(document.querySelector("[data-outside-filter]")).toBeNull());
    flush(() => setFiltered(true));
    await waitFor(() => expect(element(fixture.view, "[data-outside-filter]")).toBeTruthy());
    fixture.view.unmount();

    const notOutside = renderDialog({
      tasks: [taskOf()],
      outsideFilter: (taskId) => taskId === "another-task",
    });
    await waitFor(() => expect(element(notOutside.view, ".task-dialog__title")).toBeTruthy());
    expect(document.querySelector("[data-outside-filter]")).toBeNull();
  });

  it("uses the exact Chinese out-of-filter copy and sends the Chinese locale", async () => {
    flush(() => setLocale("zh-CN"));
    const fixture = renderDialog({
      tasks: [taskOf({ state: "completed" })],
      outsideFilter: () => true,
    });
    await waitFor(() =>
      expect(element(fixture.view, "[data-outside-filter]").textContent).toBe(
        "此任务不在当前筛选结果中",
      ),
    );
    const input = element<HTMLTextAreaElement>(fixture.view, "textarea.task-dialog__input");
    flush(() => fireEvent.input(input, { target: { value: "回复" } }));
    flush(() =>
      fireEvent.click(element<HTMLButtonElement>(fixture.view, "button.task-dialog__send")),
    );
    await waitFor(() =>
      expect(called(fixture.command, "message_send")).toEqual([
        { chat: "board1", text: "回复", reply_to: "m1", locale: "zh-CN" },
      ]),
    );
  });

  it("sends a confirmed interactive view reply to this Task without consuming the draft", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(async () => new Response("<div>Forecast</div>")),
    );
    try {
      const fixture = renderDialog({
        tasks: [taskOf({ state: "completed" })],
        messages: [
          messageOf("m1", "Print hello"),
          messageOf("m2", "", {
            author: { kind: "bot", id: "b1" },
            card: { kind: "widget", file: "forecast", input: { title: "Forecast" } },
          }),
        ],
      });
      const frame = await screen.findByTitle<HTMLIFrameElement>("Forecast");
      const input = screen.getByRole<HTMLTextAreaElement>("textbox");
      flush(() => fireEvent.input(input, { target: { value: "Unfinished draft" } }));
      flush(() =>
        window.dispatchEvent(
          new MessageEvent("message", {
            source: frame.contentWindow,
            origin: window.location.origin,
            data: {
              neha: "widget-message",
              payload: { type: "propose-message", text: "Show monthly totals" },
            },
          }),
        ),
      );
      expect(called(fixture.command, "message_send")).toHaveLength(0);
      const proposal = screen.getByRole("region", { name: t("widget.propose.title") });
      flush(() => fireEvent.click(within(proposal).getByRole("button", { name: "Send" })));
      await waitFor(() => expect(screen.queryByText("Show monthly totals")).toBeNull());
      expect(called(fixture.command, "message_send")).toEqual([
        { chat: "board1", text: "Show monthly totals", reply_to: "m1", locale: "en-US" },
      ]);
      expect(input.value).toBe("Unfinished draft");
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it("renders a ViewCard in the work log and fills the focused reply draft from its prompt action", async () => {
    const fixture = renderDialog({
      tasks: [taskOf({ state: "completed" })],
      messages: [
        messageOf("m1", "Print hello"),
        viewCardMessage("m-vc", "Q3 Plan Summary", "Generate a Q3 Page", "Monthly $4,200"),
      ],
    });
    await waitFor(() => expect(element(fixture.view, ".view-card")).toBeTruthy());
    expect(element(fixture.view, ".view-card__title").textContent).toBe("Q3 Plan Summary");
    expect(element(fixture.view, ".view-card").textContent).toContain("Ready");
    const prompt = [...document.querySelectorAll<HTMLButtonElement>(".view-card button")].find(
      (button) => button.textContent?.trim() === "Generate a Q3 Page",
    );
    if (!prompt) throw new Error("no ViewCard prompt action");
    const input = element<HTMLTextAreaElement>(fixture.view, "textarea.task-dialog__input");
    flush(() => fireEvent.click(prompt));
    await waitFor(() => expect(input.value).toBe("Generate a Q3 Page"));
    expect(document.activeElement).toBe(input);
    await waitFor(() => {
      expect(input.selectionStart).toBe("Generate a Q3 Page".length);
      expect(input.selectionEnd).toBe("Generate a Q3 Page".length);
    });
    flush(() =>
      fireEvent.click(element<HTMLButtonElement>(fixture.view, "button.task-dialog__send")),
    );
    await waitFor(() =>
      expect(called(fixture.command, "message_send")).toEqual([
        {
          chat: "board1",
          text: "Generate a Q3 Page",
          reply_to: "m1",
          locale: "en-US",
        },
      ]),
    );
  });

  it("appends a ViewCard prompt to an existing draft and replaces whitespace-only text", async () => {
    const fixture = renderDialog({
      tasks: [taskOf({ state: "completed" })],
      messages: [
        messageOf("m1", "Print hello"),
        viewCardMessage("m-vc", "Plan summary", "Follow up plan"),
      ],
    });
    await waitFor(() => expect(element(fixture.view, ".view-card")).toBeTruthy());
    const input = element<HTMLTextAreaElement>(fixture.view, "textarea.task-dialog__input");
    const prompt = () => {
      const found = [...document.querySelectorAll<HTMLButtonElement>(".view-card button")].find(
        (button) => button.textContent?.trim() === "Follow up plan",
      );
      if (!found) throw new Error("no ViewCard prompt action");
      return found;
    };

    flush(() => fireEvent.input(input, { target: { value: "   " } }));
    flush(() => fireEvent.click(prompt()));
    await waitFor(() => expect(input.value).toBe("Follow up plan"));
    await waitFor(() => expect(input.selectionStart).toBe("Follow up plan".length));
    expect(document.activeElement).toBe(input);

    flush(() => fireEvent.input(input, { target: { value: "Existing notes  " } }));
    flush(() => fireEvent.click(prompt()));
    const appended = "Existing notes\nFollow up plan";
    await waitFor(() => expect(input.value).toBe(appended));
    await waitFor(() => expect(input.selectionStart).toBe(appended.length));
    expect(input.selectionEnd).toBe(appended.length);
    expect(document.activeElement).toBe(input);
  });

  it("hides ViewCard prompt actions while sending and restores them after the send settles", async () => {
    const sendGate = deferred();
    const fixture = renderDialog({
      tasks: [taskOf({ state: "completed" })],
      messages: [
        messageOf("m1", "Print hello"),
        viewCardMessage("m-vc", "Plan summary", "Follow up plan", "Status ready"),
      ],
      waitOn: (name) => (name === "message_send" ? sendGate.promise : undefined),
    });
    await waitFor(() => expect(element(fixture.view, ".view-card")).toBeTruthy());
    const labels = () =>
      [...document.querySelectorAll<HTMLButtonElement>(".view-card button")].map((button) =>
        button.textContent?.trim(),
      );
    expect(labels()).toContain("Follow up plan");
    const input = element<HTMLTextAreaElement>(fixture.view, "textarea.task-dialog__input");
    flush(() => fireEvent.input(input, { target: { value: "Sending now" } }));
    flush(() =>
      fireEvent.click(element<HTMLButtonElement>(fixture.view, "button.task-dialog__send")),
    );
    await waitFor(() => expect(labels()).not.toContain("Follow up plan"));
    expect(labels()).toContain("Copy summary");
    expect(input.disabled).toBe(true);
    sendGate.resolve();
    await waitFor(() =>
      expect(called(fixture.command, "message_send")).toEqual([
        { chat: "board1", text: "Sending now", reply_to: "m1", locale: "en-US" },
      ]),
    );
    await waitFor(() => expect(labels()).toContain("Follow up plan"));
    expect(labels()).toContain("Copy summary");
  });

  it("keeps unchanged message rows stable across a conversation refresh", async () => {
    const [events, setEvents] = createSignal(0);
    let withSecond = false;
    const fixture = renderDialog({
      tasks: [taskOf({ state: "completed" })],
      events: () => events(),
      messages: () => [
        messageOf("m1", "Print hello"),
        ...(withSecond ? [messageOf("m2", "Second")] : []),
      ],
    });
    await waitFor(() =>
      expect(element(fixture.view, '.task-dialog__message[data-message="m1"]')).toBeTruthy(),
    );
    const row = element(fixture.view, '.task-dialog__message[data-message="m1"]');
    withSecond = true;
    flush(() => setEvents(1));
    await waitFor(() =>
      expect(element(fixture.view, '.task-dialog__message[data-message="m2"]')).toBeTruthy(),
    );
    expect(element(fixture.view, '.task-dialog__message[data-message="m1"]')).toBe(row);
  });

  it("hides empty message text and Bot Markdown while keeping Cards, including card-only root turns", async () => {
    const fixture = renderDialog({
      tasks: [taskOf({ state: "completed" })],
      messages: [
        messageOf("m1", "Print hello"),
        viewCardMessage("m-u", "User card", "Prompt user", undefined, {
          text: "   ",
          author: { kind: "user", id: "u1" },
        }),
        viewCardMessage("m-b", "Bot card", "Prompt bot", undefined, {
          text: " \n ",
          author: { kind: "bot", id: "b1" },
        }),
      ],
    });
    await waitFor(() =>
      expect(document.querySelectorAll(".task-dialog .view-card")).toHaveLength(2),
    );
    expect(document.querySelectorAll(".task-dialog__markdown")).toHaveLength(0);
    expect(
      [...document.querySelectorAll(".task-dialog__text")].map((node) => node.textContent),
    ).toEqual(["Print hello"]);
    expect(document.body.textContent).toContain("User card");
    expect(document.body.textContent).toContain("Bot card");
    fixture.view.unmount();

    const readyRoot = renderDialog({
      tasks: [taskOf({ state: "ready" })],
      messages: [
        viewCardMessage("m1", "Ready card", "Follow up plan", undefined, {
          text: "   ",
          author: { kind: "user", id: "u1" },
        }),
      ],
    });
    await waitFor(() =>
      expect(
        element(readyRoot.view, '.task-dialog__message[data-message="m1"] .view-card'),
      ).toBeTruthy(),
    );
    expect(document.querySelector(".task-dialog__instructions")).toBeNull();
    expect(document.querySelector(".task-dialog__text")).toBeNull();
    expect(document.querySelector(".task-dialog__markdown")).toBeNull();
  });

  it("writes a ViewCard prompt into the current Task's draft across the related-Task trail", async () => {
    const fixture = renderDialog({
      tasks: [taskOf({ needs: ["t0"] }), taskOf({ task: "t0", thread: "m0", root_message: "m0" })],
      titles: { m1: "Print hello", m0: "Prepare outline" },
      messages: (args) =>
        args.thread === "m0"
          ? [messageOf("m0", "Prepare outline")]
          : [
              messageOf("m1", "Print hello"),
              viewCardMessage("m-vc", "Plan summary", "Follow up plan"),
            ],
    });
    await waitFor(() =>
      expect(element(fixture.view, '.task-dialog__task-link[data-task-id="t0"]')).toBeTruthy(),
    );
    await waitFor(() => expect(element(fixture.view, ".view-card")).toBeTruthy());
    const prompt = [...document.querySelectorAll<HTMLButtonElement>(".view-card button")].find(
      (button) => button.textContent?.trim() === "Follow up plan",
    );
    if (!prompt) throw new Error("no ViewCard prompt action");
    flush(() => fireEvent.click(prompt));
    const input = element<HTMLTextAreaElement>(fixture.view, "textarea.task-dialog__input");
    await waitFor(() => expect(input.value).toBe("Follow up plan"));
    expect(document.activeElement).toBe(input);

    flush(() =>
      fireEvent.click(
        element<HTMLButtonElement>(fixture.view, '.task-dialog__task-link[data-task-id="t0"]'),
      ),
    );
    await waitFor(() =>
      expect(element(fixture.view, ".task-dialog__title").textContent).toBe("Prepare outline"),
    );
    await waitFor(() => expect(input.value).toBe(""));
    flush(() => fireEvent.click(element<HTMLButtonElement>(fixture.view, ".task-dialog__back")));
    await waitFor(() =>
      expect(element(fixture.view, ".task-dialog__title").textContent).toBe("Print hello"),
    );
    await waitFor(() => expect(input.value).toBe("Follow up plan"));
  });

  it("hides ViewCard prompt actions when the reader cannot post to the Board or Group", async () => {
    const messages = [
      messageOf("m1", "Print hello"),
      viewCardMessage("m-vc", "Plan summary", "Follow up plan", "Status ready"),
    ];
    const readBoard: BoardView = {
      ...board,
      members: [{ member: { kind: "user", id: "u1" }, role: "read" }],
    };
    const readOnly = renderDialog({
      tasks: [taskOf({ state: "completed" })],
      board: readBoard,
      messages,
    });
    await waitFor(() => expect(element(readOnly.view, ".view-card")).toBeTruthy());
    expect(document.querySelector(".task-dialog__readonly")).toBeTruthy();
    let labels = [...document.querySelectorAll<HTMLButtonElement>(".view-card button")].map(
      (button) => button.textContent?.trim(),
    );
    expect(labels).not.toContain("Follow up plan");
    expect(labels).toContain("Copy summary");
    readOnly.view.unmount();

    const archived = renderDialog({
      tasks: [taskOf({ state: "completed" })],
      board: { ...board, archived: true },
      messages,
    });
    await waitFor(() => expect(element(archived.view, ".view-card")).toBeTruthy());
    expect(document.querySelector(".task-dialog__readonly")).toBeTruthy();
    labels = [...document.querySelectorAll<HTMLButtonElement>(".view-card button")].map((button) =>
      button.textContent?.trim(),
    );
    expect(labels).not.toContain("Follow up plan");
    expect(labels).toContain("Copy summary");
    archived.view.unmount();

    const readGroup: Group = {
      ...group,
      owner: "u2",
      members: [{ member: { kind: "user", id: "u1" }, role: "read" }],
    };
    const groupReadOnly = renderDialog({
      target: { kind: "group", container: "g1", task: "t1", thread: "m1" },
      board: null,
      boards: [],
      groups: [readGroup],
      tasks: [taskOf({ group: "g1", owner: "u2" })],
      titles: { m1: "Group task" },
      initialTitle: "Group task",
      messages: [
        messageOf("m1", "Group task", { chat: "g1" }),
        viewCardMessage("m-vc", "Plan summary", "Follow up plan", "Status ready"),
      ],
    });
    await waitFor(() => expect(element(groupReadOnly.view, ".view-card")).toBeTruthy());
    expect(document.querySelector(".task-dialog__readonly")).toBeTruthy();
    labels = [...document.querySelectorAll<HTMLButtonElement>(".view-card button")].map((button) =>
      button.textContent?.trim(),
    );
    expect(labels).not.toContain("Follow up plan");
    expect(labels).toContain("Copy summary");
  });

  it("moves the out-of-filter note with the related-Task trail and hides it while loading or errored", async () => {
    const fixture = renderDialog({
      tasks: [taskOf({ needs: ["t0"] }), taskOf({ task: "t0", thread: "m0", root_message: "m0" })],
      titles: { m1: "Print hello", m0: "Prepare outline" },
      messages: (args) =>
        args.thread === "m0"
          ? [messageOf("m0", "Prepare outline")]
          : [messageOf("m1", "Print hello")],
      outsideFilter: (taskId) => taskId === "t0",
    });
    await waitFor(() =>
      expect(element(fixture.view, '.task-dialog__task-link[data-task-id="t0"]')).toBeTruthy(),
    );
    expect(document.querySelector("[data-outside-filter]")).toBeNull();
    flush(() =>
      fireEvent.click(
        element<HTMLButtonElement>(fixture.view, '.task-dialog__task-link[data-task-id="t0"]'),
      ),
    );
    await waitFor(() =>
      expect(element(fixture.view, ".task-dialog__title").textContent).toBe("Prepare outline"),
    );
    await waitFor(() =>
      expect(element(fixture.view, "[data-outside-filter]").textContent).toBe(
        "This task isn't in the current filter results",
      ),
    );
    flush(() => fireEvent.click(element<HTMLButtonElement>(fixture.view, ".task-dialog__back")));
    await waitFor(() =>
      expect(element(fixture.view, ".task-dialog__title").textContent).toBe("Print hello"),
    );
    await waitFor(() => expect(document.querySelector("[data-outside-filter]")).toBeNull());
    fixture.view.unmount();

    const listGate = deferred();
    const taskGate = deferred();
    const loading = renderDialog({
      tasks: [taskOf({ state: "completed" })],
      initialTask: null,
      initialTitle: "Print hello",
      outsideFilter: () => true,
      waitOn: (name) =>
        name === "task_list"
          ? listGate.promise
          : name === "task_show"
            ? taskGate.promise
            : undefined,
    });
    await waitFor(() => expect(document.querySelector(".task-dialog__loading")).toBeTruthy());
    expect(document.querySelector(".task-dialog__error-state")).toBeNull();
    expect(document.querySelector("[data-outside-filter]")).toBeNull();
    listGate.resolve();
    taskGate.resolve();
    await waitFor(() => expect(element(loading.view, "[data-outside-filter]")).toBeTruthy());
  });

  it("closes the More menu before the card from the close control", async () => {
    const fixture = renderDialog();
    await waitFor(() => expect(element(fixture.view, ".task-dialog__more")).toBeTruthy());
    flush(() => fireEvent.click(element<HTMLButtonElement>(fixture.view, ".task-dialog__more")));
    await waitFor(() => expect(document.querySelector(".task-dialog__menu")).toBeTruthy());
    const closeButton = element<HTMLButtonElement>(fixture.view, ".task-dialog__close");
    flush(() => fireEvent.pointerDown(closeButton));
    flush(() => fireEvent.click(closeButton));
    await waitFor(() => expect(document.querySelector(".task-dialog__menu")).toBeNull());
    expect(fixture.onClose).not.toHaveBeenCalled();
    expect(element(fixture.view, ".task-dialog")).toBeTruthy();
    flush(() => fireEvent.click(closeButton));
    expect(fixture.onClose).toHaveBeenCalledTimes(1);
  });
  it("dictates into the Task reply at the caret, restores polished text, and opens Model settings when no voice Model exists", async () => {
    class FakeMediaRecorder {
      static isTypeSupported = () => true;
      mimeType = "audio/webm;codecs=opus";
      state = "inactive";
      ondataavailable: ((event: { data: Blob }) => void) | null = null;
      onstop: (() => void) | null = null;
      start() {
        this.state = "recording";
      }
      stop() {
        this.state = "inactive";
        queueMicrotask(() => this.onstop?.());
      }
    }
    const stopTrack = vi.fn();
    Object.defineProperty(window.navigator, "mediaDevices", {
      configurable: true,
      value: { getUserMedia: vi.fn(async () => ({ getTracks: () => [{ stop: stopTrack }] })) },
    });
    vi.stubGlobal("MediaRecorder", FakeMediaRecorder);
    try {
      const auto = {
        provider_id: "p1",
        provider_name: "OpenAI",
        provider_scope: "space" as const,
        model_id: "m1",
        model: "gpt-4o-transcribe",
        display_name: "GPT-4o Transcribe",
      };
      const config = vi.spyOn(api, "voiceConfig").mockResolvedValue({
        available: true,
        auto,
        models: [auto],
      });
      const transcribe = vi.spyOn(api, "transcribeAudio").mockResolvedValue({
        raw_text: "um hello",
        text: "Hello.",
      });
      const onOpenModelsSettings = vi.fn();
      const fixture = renderDialog({ supportsVoice: true, onOpenModelsSettings });
      await waitFor(() =>
        expect(element<HTMLButtonElement>(fixture.view, ".task-dialog__mic").disabled).toBe(false),
      );
      const input = element<HTMLTextAreaElement>(fixture.view, "textarea.task-dialog__input");
      flush(() => {
        fireEvent.focus(input);
        fireEvent.input(input, { target: { value: "Hi " } });
        input.setSelectionRange(3, 3);
      });
      flush(() => fireEvent.click(element<HTMLButtonElement>(fixture.view, ".task-dialog__mic")));
      await waitFor(() => expect(element(fixture.view, ".task-dialog__dictation")).toBeTruthy());
      await waitFor(() =>
        expect(
          element<HTMLButtonElement>(fixture.view, ".task-dialog__dictation-done"),
        ).toBeTruthy(),
      );
      flush(() =>
        fireEvent.click(element<HTMLButtonElement>(fixture.view, ".task-dialog__dictation-done")),
      );
      await waitFor(() =>
        expect(
          element<HTMLTextAreaElement>(fixture.view, "textarea.task-dialog__input").value,
        ).toBe("Hi Hello."),
      );
      expect(transcribe).toHaveBeenCalledTimes(1);
      expect(stopTrack).toHaveBeenCalledTimes(1);
      const restore = element<HTMLButtonElement>(fixture.view, ".task-dialog__dictation-link");
      expect(restore.textContent).toBe(t("chatActions.dictation.restore"));
      flush(() => fireEvent.click(restore));
      await waitFor(() =>
        expect(
          element<HTMLTextAreaElement>(fixture.view, "textarea.task-dialog__input").value,
        ).toBe("Hi um hello"),
      );

      // No speech Model: the calm notice carries the Model settings shortcut.
      config.mockResolvedValue({ available: false, auto: null, models: [] });
      flush(() => fireEvent.click(element<HTMLButtonElement>(fixture.view, ".task-dialog__mic")));
      await waitFor(() =>
        expect(element(fixture.view, ".task-dialog__dictation-status")).toBeTruthy(),
      );
      expect(element(fixture.view, ".task-dialog__dictation-status").textContent).toContain(
        t("chatActions.dictation.noModel"),
      );
      flush(() =>
        fireEvent.click(element<HTMLButtonElement>(fixture.view, ".task-dialog__dictation-link")),
      );
      expect(onOpenModelsSettings).toHaveBeenCalledTimes(1);
    } finally {
      Reflect.deleteProperty(window.navigator, "mediaDevices");
      vi.unstubAllGlobals();
    }
  });

  it("shows waiting credentials from a Thread-bound wake Run even when it is not task.active_run", async () => {
    const groupContainer: Group = {
      id: "g1",
      owner: "u1",
      name: "Ops",
      created: "2026-01-01T00:00:00.000Z",
      members: [
        { member: { kind: "user", id: "u1" }, role: "manage" },
        { member: { kind: "bot", id: "b1" }, role: "post" },
      ],
      status: "waiting",
      active_runs: [{ run: "r-wake", bot: "b1", status: "waiting", thread_id: "m1" }],
    };
    renderDialog({
      target: { kind: "group", container: "g1", task: "t1", thread: "m1" },
      groups: [groupContainer],
      tasks: [taskOf({ group: "g1", state: "blocked", active_run: "r-main", thread: "m1" })],
      credentials: [
        {
          request: "v-wake",
          run: "r-wake",
          chat: "g1",
          bot: "b1",
          kind: "secret",
          name: "deploy-token",
          label: "Deploy token",
          purpose: "Finish background deploy.",
          saved: false,
          declined: false,
        },
        {
          request: "v-other",
          run: "r-other-thread",
          chat: "g1",
          bot: "b1",
          kind: "secret",
          name: "other-token",
          label: "Other token",
          purpose: "Unrelated Thread.",
          saved: false,
          declined: false,
        },
      ],
    });
    await waitFor(() =>
      expect(document.querySelector('button[aria-label="Open Deploy token"]')).toBeTruthy(),
    );
    expect(document.body.textContent).not.toContain("Other token");
  });

  it("matches waiting credentials by request.thread on a standalone Board even for Subagent Runs", async () => {
    renderDialog({
      tasks: [taskOf({ state: "blocked", active_run: "r-main", thread: "m1" })],
      credentials: [
        {
          request: "v-sub",
          run: "r-subagent",
          chat: "board1",
          thread: "m1",
          bot: "b1",
          kind: "secret",
          name: "subagent-token",
          label: "Subagent token",
          purpose: "Authenticate subagent call.",
          saved: false,
          declined: false,
        },
        {
          request: "v-wrong-thread",
          run: "r-main",
          chat: "board1",
          thread: "m-other",
          bot: "b1",
          kind: "secret",
          name: "other-board-token",
          label: "Other board token",
          purpose: "Belongs to another Task.",
          saved: false,
          declined: false,
        },
      ],
    });
    await waitFor(() =>
      expect(document.querySelector('button[aria-label="Open Subagent token"]')).toBeTruthy(),
    );
    expect(document.body.textContent).not.toContain("Other board token");
  });

  it("shows a non-owner member's own credential card with its Bot picture", async () => {
    const request: VaultRequest = {
      request: "v-board",
      run: "r1",
      chat: "board1",
      thread: "m1",
      bot: "b1",
      kind: "secret",
      name: "site-api-key",
      label: "Site login",
      purpose: "Sign in to the board site.",
      saved: false,
      declined: false,
    };
    renderDialog({
      tasks: [taskOf({ owner: "u2", state: "blocked", active_run: "r1" })],
      credentials: [request],
      bots: [
        botOf({
          id: "b1",
          name: "Scout",
          picture: { engine: "vermilion" } as Bot["picture"],
        }),
      ],
    });
    const open = await waitFor(() => {
      const found = document.querySelector<HTMLButtonElement>(
        'button[aria-label="Open Site login"]',
      );
      if (!found) throw new Error("no credential card");
      return found;
    });
    flush(() => fireEvent.click(open));
    const dialog = await waitFor(() => {
      const found = document.querySelector<HTMLElement>('[class~="credential-dialog"]');
      if (!found) throw new Error("no credential dialog");
      return found;
    });
    expect(dialog.querySelector("[data-avatar-engine]")?.getAttribute("data-avatar-engine")).toBe(
      "vermilion",
    );
    const input = dialog.querySelector<HTMLInputElement>('input[name="vault_value"]');
    if (!input) throw new Error("no credential value field");
    flush(() => fireEvent.input(input, { target: { value: "board-draft" } }));
    expect(input.value).toBe("board-draft");
  });

  it("guides assignee selection when moving an unassigned plain-Group Draft Task to Ready", async () => {
    const twoBotGroup: Group = {
      id: "g1",
      owner: "u1",
      name: "Ops",
      created: "2026-01-01T00:00:00.000Z",
      members: [
        { member: { kind: "user", id: "u1" }, role: "manage" },
        { member: { kind: "bot", id: "b1" }, role: "post" },
        { member: { kind: "bot", id: "b2" }, role: "post" },
      ],
      status: "idle",
      active_runs: [],
    };
    const twoBotDialog = renderDialog({
      target: { kind: "group", container: "g1", task: "t1", thread: "m1" },
      groups: [twoBotGroup],
      bots: [botOf({ id: "b1", name: "Scout" }), botOf({ id: "b2", name: "Quill" })],
      tasks: [taskOf({ group: "g1", state: "draft", assignee: null, thread: "m1" })],
    });
    const moreButton = await screen.findByRole("button", {
      name: /More actions/i,
    });
    flush(() => fireEvent.click(moreButton));
    const readyAction = await waitFor(() => {
      const item = document.querySelector<HTMLButtonElement>(
        '[role="menu"] [data-task-action="set-ready"]',
      );
      if (!item) throw new Error("set-ready action not open yet");
      return item;
    });
    flush(() => fireEvent.click(readyAction));
    // With two assignable Bots, opens the edit sheet instead of calling task_set_state directly.
    await waitFor(() =>
      expect(document.querySelectorAll('[role="dialog"]').length).toBeGreaterThanOrEqual(2),
    );
    expect(called(twoBotDialog.command, "task_set_state")).toHaveLength(0);
    twoBotDialog.view.unmount();

    const oneBotGroup: Group = {
      ...twoBotGroup,
      members: [
        { member: { kind: "user", id: "u1" }, role: "manage" },
        { member: { kind: "bot", id: "b1" }, role: "post" },
      ],
    };
    const oneBotDialog = renderDialog({
      target: { kind: "group", container: "g1", task: "t1", thread: "m1" },
      groups: [oneBotGroup],
      bots: [botOf({ id: "b1", name: "Scout" })],
      tasks: [taskOf({ group: "g1", state: "draft", assignee: null, thread: "m1" })],
    });
    const soleMore = await screen.findByRole("button", {
      name: /More actions/i,
    });
    flush(() => fireEvent.click(soleMore));
    const soleReady = await waitFor(() => {
      const item = document.querySelector<HTMLButtonElement>(
        '[role="menu"] [data-task-action="set-ready"]',
      );
      if (!item) throw new Error("set-ready action not open yet");
      return item;
    });
    flush(() => fireEvent.click(soleReady));
    await waitFor(() =>
      expect(called(oneBotDialog.command, "task_update")).toEqual([{ task: "t1", assignee: "b1" }]),
    );
    await waitFor(() =>
      expect(called(oneBotDialog.command, "task_set_state")).toEqual([
        { task: "t1", state: "ready" },
      ]),
    );
  });

  it("localizes a failure sentence passed as initialTitle", async () => {
    flush(() => setLocale("zh-CN"));
    try {
      const raw = "I could not answer: the Provider cut the reply at its output limit";
      const fixture = renderDialog({
        tasks: [],
        titles: {},
        initialTask: null,
        initialTitle: raw,
      });
      await waitFor(() =>
        expect(
          within(document.body).getByRole<HTMLHeadingElement>("heading", { level: 1 }).textContent,
        ).toBe(t("chat.failure.truncated")),
      );
      expect(document.body.textContent).not.toContain("Provider cut");
      fixture.view.unmount();
    } finally {
      flush(() => setLocale("en-US"));
    }
  });
});

describe("TaskDialog copy link", () => {
  it("copies the Task Thread link from the More menu's first item and shows host feedback", async () => {
    setSpaceExternalOrigin("https://neha.example");
    const writeText = vi.fn(async (_text: string) => {});
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { writeText },
    });
    const fixture = renderDialog();
    try {
      const more = await waitFor(() =>
        within(document.body).getByRole<HTMLButtonElement>("button", { name: /More actions/ }),
      );
      flush(() => fireEvent.click(more));
      const copy = await waitFor(() => {
        const found = document.querySelector<HTMLButtonElement>('[data-task-action="copy-link"]');
        if (!found) throw new Error("no copy link action");
        return found;
      });
      const actions = [
        ...document.querySelectorAll<HTMLButtonElement>('[role="menu"] [data-task-action]'),
      ];
      expect(actions[0]?.dataset.taskAction).toBe("copy-link");
      flush(() => fireEvent.click(copy));
      await waitFor(() =>
        expect(writeText).toHaveBeenCalledWith("https://neha.example/?chat=board1&thread=m1"),
      );
      await waitFor(() =>
        expect(document.querySelector("[data-chat-receipt]")?.textContent).toBe("Link copied"),
      );
      expect(document.querySelectorAll("[data-chat-receipt][aria-hidden=true]")).toHaveLength(1);
      expect(document.querySelectorAll("[data-copy-link-receipt] [role=status]")).toHaveLength(1);
    } finally {
      fixture.view.unmount();
      Reflect.deleteProperty(navigator, "clipboard");
      setSpaceExternalOrigin(null);
    }
  });

  it("offers Copy link on a read-only Task", async () => {
    setSpaceExternalOrigin("https://neha.example");
    const writeText = vi.fn(async (_text: string) => {});
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { writeText },
    });
    const fixture = renderDialog({
      board: {
        ...board,
        members: [{ member: { kind: "user", id: "u1" }, role: "read" }],
      },
    });
    try {
      const more = await waitFor(() =>
        within(document.body).getByRole<HTMLButtonElement>("button", { name: /More actions/ }),
      );
      flush(() => fireEvent.click(more));
      const copy = await waitFor(() => {
        const found = document.querySelector<HTMLButtonElement>('[data-task-action="copy-link"]');
        if (!found) throw new Error("no copy link action");
        return found;
      });
      flush(() => fireEvent.click(copy));
      await waitFor(() =>
        expect(writeText).toHaveBeenCalledWith("https://neha.example/?chat=board1&thread=m1"),
      );
    } finally {
      fixture.view.unmount();
      Reflect.deleteProperty(navigator, "clipboard");
      setSpaceExternalOrigin(null);
    }
  });
});

describe("TaskDialog work progress", () => {
  const plan: WorkPlan = {
    updated_at: "2026-01-01T10:00:00.000Z",
    entries: [
      { title: "Read request", state: "done" },
      { title: "Research", state: "done" },
      { title: "Write report", state: "doing", note: "Drafting the summary" },
      { title: "Send report", state: "pending" },
    ],
  };

  it("shows the full plan from the named Thread read and folds a terminal plan", async () => {
    const active = renderDialog({
      tasks: [
        taskOf({
          state: "in_progress",
          active_run: "r1",
          work_plan_summary: {
            done: 2,
            total: 4,
            doing_count: 1,
            current_title: "Write report",
            next_title: "Send report",
            updated_at: plan.updated_at,
          },
        }),
      ],
      threadWorkPlan: { m1: plan },
    });
    try {
      await waitFor(() =>
        expect(
          document.querySelectorAll("[data-work-progress-list] [data-work-progress-step]"),
        ).toHaveLength(4),
      );
      const progress = document.querySelector<HTMLElement>("[data-work-progress-list]");
      expect(progress?.textContent).toContain("Work progress");
      expect(progress?.textContent).toContain("2");
      expect(progress?.textContent).toContain("2 steps left");
      expect(progress?.textContent).toContain("Write report");
      expect(progress?.querySelector("[data-work-progress-archive]")).toBeNull();
    } finally {
      active.view.unmount();
    }

    const completedPlan: WorkPlan = {
      ...plan,
      entries: plan.entries.map((entry) => ({ ...entry, state: "done" as const })),
    };
    const archived = renderDialog({
      tasks: [
        taskOf({
          state: "completed",
          archived_at: "2026-01-02T00:00:00.000Z",
          work_plan_summary: {
            done: 4,
            total: 4,
            doing_count: 0,
            updated_at: plan.updated_at,
          },
        }),
      ],
      threadWorkPlan: { m1: completedPlan },
    });
    try {
      await waitFor(() =>
        expect(
          document.querySelector("[data-work-progress-list] [data-work-progress-archive]"),
        ).toBeTruthy(),
      );
      await waitFor(() =>
        expect(document.querySelector("[data-work-progress-list]")?.textContent).toContain(
          "Completed",
        ),
      );
      const archive = document.querySelector<HTMLButtonElement>(
        "[data-work-progress-list] [data-work-progress-archive]",
      );
      expect(archive?.getAttribute("aria-expanded")).toBe("false");
      expect(archive?.textContent).toContain("4/4");
      expect(archive?.textContent).toContain("Completed");
      expect(
        document.querySelectorAll("[data-work-progress-list] [data-work-progress-step]"),
      ).toHaveLength(0);
      flush(() => fireEvent.click(archive!));
      await waitFor(() =>
        expect(
          document.querySelectorAll("[data-work-progress-list] [data-work-progress-step]"),
        ).toHaveLength(4),
      );
    } finally {
      archived.view.unmount();
    }
  });

  it("prefers the shared store and omits the list when no progress exists", async () => {
    const store = createWorkPlanStore();
    store.seedPlan("board1", "m1", {
      ...plan,
      updated_at: "2026-01-01T10:05:00.000Z",
      entries: [
        { title: "Read request", state: "done" },
        { title: "Research", state: "done" },
        { title: "Write report", state: "doing" },
        { title: "Send report", state: "pending" },
      ],
    });
    flush();
    const fixture = renderDialog({
      tasks: [
        taskOf({
          state: "in_progress",
          work_plan_summary: {
            done: 1,
            total: 4,
            doing_count: 1,
            updated_at: plan.updated_at,
          },
        }),
      ],
      workPlans: store,
    });
    try {
      await waitFor(() =>
        expect(
          document.querySelectorAll("[data-work-progress-list] [data-work-progress-step]"),
        ).toHaveLength(4),
      );
      const progress = document.querySelector<HTMLElement>("[data-work-progress-list]");
      expect(progress?.querySelector("[data-work-progress-done]")?.textContent).toContain("2");
      expect(progress?.textContent).toContain("Write report");
    } finally {
      fixture.view.unmount();
    }

    const none = renderDialog({ tasks: [taskOf()] });
    try {
      await waitFor(() => expect(document.querySelector(".task-dialog__title")).toBeTruthy());
      expect(document.querySelector("[data-work-progress-list]")).toBeNull();
    } finally {
      none.view.unmount();
    }
  });

  it("shows a retryable error when the plan read fails and retries on demand", async () => {
    const reject: Record<string, unknown> = { group_threads_list: new Error("failed") };
    const fixture = renderDialog({
      tasks: [
        taskOf({
          state: "in_progress",
          work_plan_summary: {
            done: 2,
            total: 4,
            doing_count: 1,
            current_title: "Write report",
            updated_at: plan.updated_at,
          },
        }),
      ],
      threadWorkPlan: { m1: plan },
      reject,
    });
    try {
      await waitFor(() =>
        expect(document.querySelector("[data-work-progress-error]")).toBeTruthy(),
      );
      expect(document.querySelector("[data-work-progress-loading]")).toBeNull();
      delete reject.group_threads_list;
      const before = called(fixture.command, "group_threads_list").length;
      flush(() =>
        fireEvent.click(document.querySelector<HTMLButtonElement>("[data-work-progress-retry]")!),
      );
      await waitFor(() =>
        expect(
          document.querySelectorAll("[data-work-progress-list] [data-work-progress-step]"),
        ).toHaveLength(4),
      );
      expect(called(fixture.command, "group_threads_list").length).toBeGreaterThan(before);
    } finally {
      fixture.view.unmount();
    }
  });

  it("does not refetch a full plan already in the store or a zero-step summary", async () => {
    const store = createWorkPlanStore();
    store.seedPlan("board1", "m1", plan);
    flush();
    const settled = renderDialog({
      tasks: [
        taskOf({
          state: "in_progress",
          work_plan_summary: {
            done: 2,
            total: 4,
            doing_count: 1,
            updated_at: plan.updated_at,
          },
        }),
      ],
      workPlans: store,
    });
    try {
      await waitFor(() =>
        expect(
          document.querySelectorAll("[data-work-progress-list] [data-work-progress-step]"),
        ).toHaveLength(4),
      );
      expect(
        called(settled.command, "group_threads_list").filter((args) => args.archived === "include"),
      ).toHaveLength(0);
    } finally {
      settled.view.unmount();
    }

    const zero = renderDialog({
      tasks: [
        taskOf({
          state: "in_progress",
          work_plan_summary: {
            done: 0,
            total: 0,
            doing_count: 0,
            updated_at: plan.updated_at,
          },
        }),
      ],
    });
    try {
      await waitFor(() => expect(within(document.body).getByRole("dialog")).toBeTruthy());
      expect(document.querySelector("[data-work-progress-list]")).toBeNull();
      expect(
        called(zero.command, "group_threads_list").filter((args) => args.archived === "include"),
      ).toHaveLength(0);
    } finally {
      zero.view.unmount();
    }
  });
});
