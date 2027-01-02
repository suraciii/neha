import { cleanup, fireEvent, render, waitFor, within } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type {
  Account,
  AttentionEntry,
  Bot,
  CommandResultMap,
  Commands,
  DeferredWakeItem,
  FileSummary,
  Group,
  GroupApproval,
  Message,
  MessageRoute,
  QuestionView,
  RunActivity,
  SummonAttentionItem,
  TaskView,
  ThreadSummary,
  User,
  VaultRequest,
} from "@/shared/api";
import { ProtocolError } from "@/shared/api";
import { setLocale, t } from "@/shared/i18n";
import { createWorkPlanStore } from "@/shared/lib/chat";
import type { BackgroundProcessItem } from "@/shared/lib/computers";
import { setSpaceExternalOrigin } from "@/shared/lib/domain";
import { closeShortcutLayer } from "@/shared/lib/interaction";
import { stubMatchMedia } from "@/test/browserEnv";
import { fileOf } from "@/test/builders";
import { installStreamLayout } from "@/test/readingLayout";
import { createRunRegistry } from "../model/runRegistry";
import { createThreadCache, type ThreadCache } from "../model/threadCache";
import { type ChatFlatProps, chatPortsFromFlat } from "./chat/chatPorts.testkit";
import { ChatViewProvider } from "./chat/context";
import ThreadView from "./ThreadView";

const account = { id: "u1", display_name: "Ada", is_admin: true, role: "owner" } as Account;
const bot = { id: "b1", owner: "u1", name: "Scout" } as unknown as Bot;
const group: Group = {
  id: "g1",
  owner: "u1",
  name: "Team",
  created: "2026-01-01T00:00:00.000Z",
  members: [{ member: { kind: "bot", id: "b1" } }, { member: { kind: "user", id: "u1" } }],
  status: "idle",
  active_runs: [],
};
const root: Message = {
  id: "t1",
  chat: "g1",
  thread_id: "t1",
  author: { kind: "user", id: "u1" },
  acting: "u1",
  text: "Research this",
  file: null,
  at: "2026-01-01T09:00:00.000Z",
  seq: "t1",
  run: null,
};
const background: NonNullable<ThreadSummary["background"]> = [
  { subagent: "s1", title: "Research", status: "running", run: "sub1" },
];
const questionMessage: Message = {
  ...root,
  id: "r-question",
  thread_id: "t1",
  author: { kind: "bot", id: "b1" },
  acting: "u1",
  text: "Pick a time",
  card: {
    kind: "question",
    question: "q1",
    input: {
      text: "Pick a time",
      detail: "The Group needs a time.",
      options: ["8:30", "20:00"],
    },
  },
};
const question: QuestionView = {
  question: "q1",
  answer: null,
  message: "r-question",
  run: "r1",
  chat: "g1",
  bot: "b1",
  acting: "u1",
  step: 1,
  index: 0,
  call: "ask",
  input: {
    text: "Pick a time",
    detail: "The Group needs a time.",
    options: ["8:30", "20:00"],
  },
  decision: null,
  expired: false,
  expires_at: null,
  closed: false,
  seq: "2",
};

function summary(thread: string, items = background): ThreadSummary {
  return {
    thread: {
      id: thread,
      chat: "g1",
      author: { kind: "user", id: "u1" },
      preview: "Research this",
      created: "2026-01-01T09:00:00.000Z",
      created_seq: thread,
      reply_count: 0,
      participants: [{ kind: "user", id: "u1" }],
      last_activity: "2026-01-01T09:00:00.000Z",
      last_activity_seq: thread,
    },
    status: "idle",
    background: items,
  };
}

function deferredWake(overrides: Partial<DeferredWakeItem> = {}): DeferredWakeItem {
  return {
    bot: "b1",
    chat: "g1",
    acting: "u1",
    reason: "Check CI",
    due_at: new Date(Date.now() + 5 * 60_000).toISOString(),
    created_at: new Date().toISOString(),
    consecutive_wakes: 0,
    max_wakes: 8,
    can_cancel: true,
    ...overrides,
  };
}

function taskOf(overrides: Partial<TaskView> = {}): TaskView {
  return {
    task: "task-1",
    group: "g1",
    root_message: "t1",
    thread: "t1",
    title: "Align rollout",
    owner: "u1",
    assignee: "b1",
    tags: [],
    needs: [],
    state: "in_progress",
    active_run: null,
    claimed_by: null,
    created: "2026-01-01T09:00:00.000Z",
    changed_seq: "1",
    ...overrides,
  };
}

function element<T extends Element>(container: HTMLElement, selector: string): T {
  const found = container.querySelector<T>(selector);
  if (!found) throw new Error(`no ${selector} in the view`);
  return found;
}

function threadView(
  options: {
    account?: Account;
    group?: Group;
    activities?: RunActivity[];
    groupApprovals?: ChatFlatProps["groupApprovals"];
    attentionEntries?: ChatFlatProps["attentionEntries"];
    attentionSummons?: ChatFlatProps["attentionSummons"];
    handledSummons?: ChatFlatProps["handledSummons"];
    onSummonDismissed?: ChatFlatProps["onSummonDismissed"];
    onRefreshAttention?: ChatFlatProps["onRefreshAttention"];
    background?: NonNullable<ThreadSummary["background"]>;
    credentials?: VaultRequest[];
    processes?: CommandResultMap["background_process_list"]["sessions"];
    questions?: Record<string, QuestionView>;
    runOriginOf?: (run: string) => string | undefined;
    isSubagentRun?: (run: string) => boolean;
    messages?: Message[];
    decideQuestion?: ChatFlatProps["onDecideQuestion"];
    threadDrafts?: Record<string, string>;
    threadDraftEdits?: Record<string, number>;
    onThreadDraft?: (thread: string, text: string) => void;
    onThreadEdit?: (thread: string, text: string) => void;
    focusRequest?: number;
    wide?: boolean;
    onToggleWide?: () => void;
    answerableQuestions?: ChatFlatProps["answerableQuestions"];
    decidingQuestion?: string | null;
    error?: string | null;
    compact?: boolean;
    mobile?: boolean | (() => boolean);
    files?: Record<string, FileSummary>;
    onRetryQuestions?: () => void;
    onSend?: ChatFlatProps["onSend"];
    holdRead?: Promise<void>;
    parentMessages?: Message[];
    onRead?: (args?: Record<string, unknown>) => Promise<unknown>;
    tasks?: TaskView[];
    summaries?: ThreadSummary[] | (() => ThreadSummary[]);
    locateMessage?: () => { thread: string; message: string; seq: number } | null;
    onNoteThreads?: (messages: Message[]) => void;
    runThreadOf?: (run: string) => string | undefined;
    onRefreshThreads?: () => Promise<ThreadSummary[] | null>;
    onThreads?: (args?: Record<string, unknown>) => Promise<ThreadSummary[]>;
    threadCache?: ThreadCache;
    workPlans?: ChatFlatProps["workPlans"];
    bots?: Bot[];
    users?: User[];
    onEditTask?: (task: TaskView, options?: { thenSetReady?: boolean }) => void;
    onTaskChanged?: () => void;
    connectionUncertain?: boolean;
    deferredWakes?: DeferredWakeItem[];
    onRunStop?: (run: string) => Promise<unknown>;
    runShow?: (args?: Record<string, unknown>) => Promise<unknown> | unknown;
    runStop?: (args?: Record<string, unknown>) => Promise<unknown> | unknown;
    activeWork?: ChatFlatProps["activeWork"];
    onOpenActiveWork?: ChatFlatProps["onOpenActiveWork"];
    taskEvents?: number;
    onTaskStatusRefresh?: (args?: Record<string, unknown>) => unknown;
    onOpenRun?: ChatFlatProps["onOpenRun"];
    threadStopped?: ChatFlatProps["threadStopped"];
    retireThreadStoppedForBot?: ChatFlatProps["retireThreadStoppedForBot"];
  } = {},
) {
  let readMessages: Message[] = options.messages ?? [root];
  const setMessages = (next: Message[]) => {
    readMessages = next;
  };
  const command = vi.fn(async (name: string, args?: Record<string, unknown>) => {
    // A list answer is a fresh wire object every time, never the fixture the
    // previous answer handed back.
    if (name === "background_process_list") {
      return { sessions: (options.processes ?? []).map((session) => ({ ...session })) };
    }
    if (name === "conversation_read") {
      if (options.onRead) return await options.onRead(args);
      if (options.holdRead) await options.holdRead;
      return { messages: readMessages, has_more: false };
    }
    if (name === "subagent_stop") {
      return { subagent: args?.subagent, status: "cancelled", runs: ["sub1"] };
    }
    if (name === "run_stop") {
      if (options.runStop) return await options.runStop(args);
      if (options.onRunStop) return await options.onRunStop(String(args?.run ?? ""));
      return { run: args?.run ?? "rq", status: "cancelled" };
    }
    if (name === "bot_active_runs") {
      if (options.activeWork) return options.activeWork;
      throw new Error("no active work configured");
    }
    if (name === "deferred_wake_list") {
      return { wakes: (options.deferredWakes ?? []).map((wake) => ({ ...wake })) };
    }
    if (name === "task_status_refresh") {
      return options.onTaskStatusRefresh?.(args) ?? { items: [] };
    }
    if (name === "group_threads_list") {
      if (options.onThreads) return await options.onThreads(args);
      return [summary("t1", threadBackground()), summary("t2", [])];
    }
    if (name === "task_promote") {
      return {
        task: "task-promoted",
        message: args?.message ?? "t1",
        state: args?.state ?? "draft",
      };
    }
    if (name === "task_update") return { task: args?.task };
    if (name === "task_set_state") return { task: args?.task, state: args?.state };
    if (name === "task_complete") return { task: args?.task, state: "completed" };
    if (name === "task_cancel") return { task: args?.task, state: "canceled" };
    if (name === "task_reopen") return { task: args?.task, state: "ready" };
    if (name === "run_show") {
      if (options.runShow) return await options.runShow(args);
      return {
        id: args?.run ?? "rq",
        chat: "g1",
        bot: "b1",
        acting: "u1",
        command: "c1",
        origin: "user",
        quiet: false,
        message: "t1",
        delivered: false,
        seq: "1",
        status: "queued",
        reply: null,
        usage: null,
        usage_seq: "0",
        error: null,
        approval: null,
        vault_request: null,
        question: null,
        cwd: null,
        once_grant: null,
        steps: [],
        actions: [],
        plan: [],
        waiting: null,
        position: 1,
        busy_elsewhere: true,
      };
    }
    throw new Error(`unexpected command ${name}`);
  });
  const commands = {
    command,
    connectionRevision: () => 1,
    supportsDeferredWakes: () => (options.deferredWakes?.length ?? 0) > 0,
    onDeferredWakeChanged: () => () => {},
  } as unknown as Commands;
  const [thread, setThread] = createSignal("t1");
  const [tasks, setTasks] = createSignal<TaskView[]>(options.tasks ?? []);
  const [liveGroup, setLiveGroup] = createSignal(options.group ?? group);
  const [threadBackground, setThreadBackground] = createSignal(options.background ?? background);
  const [questions, setQuestions] = createSignal(options.questions ?? {});
  const [groupMessageVersion, setGroupMessageVersion] = createSignal(0);
  const [taskEvents, setTaskEvents] = createSignal(options.taskEvents ?? 0);
  const viewer = options.account ?? account;
  const decideQuestion = vi.fn(options.decideQuestion ?? (() => undefined));
  const base = {
    conversationId: "g1:t1",
    workPlans: options.workPlans,
    conversationLoaded: true,
    account: viewer,
    users: options.users ?? [],
    commands,
    pageEvents: 0,
    bot: null,
    chat: null,
    group: options.group ?? group,
    bots: options.bots ?? [bot],
    groupApprovals: options.groupApprovals ?? [],
    activities: options.activities ?? [],
    attentionEntries: options.attentionEntries ?? [],
    attentionSummons: options.attentionSummons ?? [],
    handledSummons: options.handledSummons,
    onSummonDismissed: options.onSummonDismissed,
    onRefreshAttention: options.onRefreshAttention,
    computer: null,
    localComputerId: null,
    messages: options.parentMessages ?? [],
    files: options.files ?? {},
    approvals: [],
    credentials: options.credentials ?? [],
    questions: options.questions ?? {},
    runOriginOf: options.runOriginOf,
    isSubagentRun: options.isSubagentRun,
    answerableQuestions: options.answerableQuestions,
    submitting: false,
    status: "idle" as const,
    inFlightMode: "steer" as const,
    queue: null,
    busy: false,
    canStop: false,
    stopping: false,
    onStop: () => {},
    activity: null,
    stopped: null,
    focus: null,
    focusMessage: null,
    onFocused: () => {},
    screenOpen: false,
    onScreenToggle: () => {},
    waiting: null,
    waitingRun: null,
    claim: false,
    onClaimed: () => {},
    controlRequestPending: false,
    onControlRequest: () => {},
    deciding: null,
    answering: null,
    decidingQuestion: options.decidingQuestion ?? null,
    error: options.error ?? null,
    draft: "",
    edits: 0,
    onDraft: () => {},
    onEdit: () => {},
    onSend: options.onSend ?? (async () => "sent" as const),
    onDecide: () => {},
    onDecideQuestion: decideQuestion,
    threadDrafts: options.threadDrafts,
    threadDraftEdits: options.threadDraftEdits,
    onThreadDraft: options.onThreadDraft,
    onThreadEdit: options.onThreadEdit,
    onSaveCredential: () => {},
    onGrantCredential: () => {},
    onDeclineCredential: () => {},
    onAllowAll: () => {},
    onRetryQuestions: options.onRetryQuestions,
    onNoteThreads: options.onNoteThreads,
    runThreadOf: options.runThreadOf,
    onBack: () => {},
    onBot: () => {},
    onOpenActiveWork: options.onOpenActiveWork,
    onOpenRun: options.onOpenRun,
    threadStopped: options.threadStopped,
    retireThreadStoppedForBot: options.retireThreadStoppedForBot,
  };
  const flat = {
    ...base,
    get group() {
      return liveGroup();
    },
    get groupMessageVersion() {
      return groupMessageVersion();
    },
    get questions() {
      return questions();
    },
    get taskEvents() {
      return taskEvents();
    },
    get mobile() {
      return typeof options.mobile === "function" ? options.mobile() : options.mobile;
    },
    get connectionUncertain() {
      return options.connectionUncertain;
    },
  };
  const Harness = () => (
    <ChatViewProvider value={chatPortsFromFlat(flat)}>
      <ThreadView
        group={liveGroup()}
        thread={thread()}
        summaries={
          typeof options.summaries === "function"
            ? options.summaries()
            : (options.summaries ?? [summary("t1", threadBackground()), summary("t2", [])])
        }
        tasks={tasks()}
        onEditTask={options.onEditTask ?? (() => {})}
        onTaskChanged={options.onTaskChanged ?? (() => {})}
        onClose={() => {}}
        onOpenPage={() => {}}
        onRefreshThreads={options.onRefreshThreads}
        focusRequest={options.focusRequest}
        locateMessage={options.locateMessage?.()}
        wide={options.wide}
        onToggleWide={options.onToggleWide}
        compact={options.compact}
        threadCache={options.threadCache}
      />
    </ChatViewProvider>
  );
  return {
    ...render(Harness),
    command,
    commands,
    setThread,
    setTasks,
    setGroup: setLiveGroup,
    setThreadBackground,
    setQuestions,
    setMessages,
    setGroupMessageVersion,
    setTaskEvents,
    decideQuestion,
  };
}

async function openThreadMenu(view: ReturnType<typeof threadView>): Promise<HTMLElement> {
  const trigger = view.getByRole("button", { name: "More actions" });
  flush(() => fireEvent.click(trigger));
  return await waitFor(() => {
    const found = document.querySelector<HTMLElement>('[role="menu"]');
    if (!found) throw new Error("no thread menu");
    return found;
  });
}

function taskMenuItem(id: string): HTMLButtonElement {
  const found = document.querySelector<HTMLButtonElement>(`[data-task-menu-action="${id}"]`);
  if (!found) throw new Error(`no task menu action ${id}`);
  return found;
}

function taskMenuActionIds(): string[] {
  return [...document.querySelectorAll<HTMLButtonElement>("[data-task-menu-action]")].map(
    (item) => item.dataset.taskMenuAction ?? "",
  );
}

function taskMenuSeparatorCount(): number {
  return document.querySelectorAll('[role="menu"] .action-menu__sep').length;
}

async function openTaskHistory(view: ReturnType<typeof threadView>): Promise<HTMLElement> {
  await openThreadMenu(view);
  flush(() => fireEvent.click(taskMenuItem("history")));
  return await waitFor(() => {
    const found = document.querySelector<HTMLElement>('[data-task-history-dialog="true"]');
    if (!found) throw new Error("no state history dialog");
    return found;
  });
}

function dialogButton(dialog: HTMLElement, name: string): HTMLButtonElement {
  const found = [...dialog.querySelectorAll<HTMLButtonElement>("button")].find(
    (button) => button.textContent?.trim() === name || button.getAttribute("aria-label") === name,
  );
  if (!found) throw new Error(`no ${name} button in dialog`);
  return found;
}

function closeTaskHistory(dialog: HTMLElement): void {
  flush(() => fireEvent.click(dialogButton(dialog, "Close")));
}

function dialogFooterButton(dialog: HTMLElement, name: string): HTMLButtonElement {
  const found = [...dialog.querySelectorAll<HTMLButtonElement>("footer button")].find(
    (button) => button.textContent?.trim() === name,
  );
  if (!found) throw new Error(`no ${name} footer button in dialog`);
  return found;
}

afterEach(() => {
  cleanup();
  Reflect.deleteProperty(navigator, "clipboard");
  Reflect.deleteProperty(window, "visualViewport");
  vi.unstubAllGlobals();
  setSpaceExternalOrigin(null);
  flush(() => setLocale("en-US"));
});

describe("ThreadView work row and approvals", () => {
  it("keeps an answered Subagent Approval Card in its Thread after background clears", async () => {
    const view = threadView({
      background: [],
      groupApprovals: [
        {
          approval: "a-sub",
          run: "sub-finished",
          bot: "b1",
          chat: "g1",
          thread: "t1",
          subagent_title: "Research",
          acting: "u1",
          action: "act-1",
          step: 1,
          tool: "shell",
          summary: "shell: ls",
          reason: "rule",
          decided: true,
        },
        {
          approval: "a-other",
          run: "sub-other",
          bot: "b1",
          chat: "g1",
          thread: "t2",
          subagent_title: "Other",
          acting: "u1",
          action: "act-2",
          step: 1,
          tool: "shell",
          summary: "shell: pwd",
          reason: "rule",
          decided: true,
        },
      ],
    });
    await waitFor(() => expect(view.container.textContent).toContain("ls"));
    expect(view.container.textContent).not.toContain("pwd");
    const toggle = view.container.querySelector<HTMLButtonElement>(".approval__toggle");
    if (!toggle) throw new Error("no Details toggle on settled Subagent approval");
    flush(() => fireEvent.click(toggle));
    expect(view.container.textContent).toContain("For: Research");
  });

  it("keeps a live answered Subagent Approval Card anchored when background clears before reload", async () => {
    const view = threadView({
      groupApprovals: [
        {
          approval: "a-live-sub",
          run: "sub1",
          bot: "b1",
          chat: "g1",
          subagent_title: "Research",
          acting: "u1",
          action: "act-live",
          step: 1,
          tool: "shell",
          summary: "shell: live-check",
          reason: "rule",
          decided: true,
        },
      ],
    });
    await waitFor(() => expect(view.container.textContent).toContain("live-check"));
    flush(() => view.setThreadBackground([]));
    expect(view.container.textContent).toContain("live-check");
    flush(() => view.setThread("t2"));
    expect(view.container.textContent).not.toContain("live-check");
  });

  it("shows the credential requests of its own Runs, and only those", async () => {
    const view = threadView({
      credentials: [
        {
          request: "v1",
          run: "sub1",
          chat: "g1",
          bot: "b1",
          kind: "secret",
          name: "site-key",
          label: "Site key",
          purpose: "Sign in to the site.",
          saved: false,
          declined: false,
        },
        {
          request: "v2",
          run: "r-other",
          chat: "g1",
          bot: "b1",
          kind: "secret",
          name: "other-key",
          label: "Other key",
          purpose: "Another Thread's work.",
          saved: false,
          declined: false,
        },
      ],
    });

    // A Vault request names no Thread, so the Thread anchors it by the Run it
    // waits on: the Subagent working here belongs, the other Run does not.
    await waitFor(() => expect(view.container.querySelectorAll(".credential")).toHaveLength(1));
    expect(view.container.textContent).toContain("Site key");
    expect(view.container.textContent).not.toContain("Other key");
    expect(element(view.container, ".credential .credential__meta").textContent).toContain("Scout");
  });

  it("names a waiting credential in the Thread header", async () => {
    const request: VaultRequest = {
      request: "v1",
      run: "sub1",
      chat: "g1",
      bot: "b1",
      kind: "secret",
      name: "site-key",
      label: "Site key",
      purpose: "Sign in to the site.",
      saved: false,
      declined: false,
    };
    const entry: AttentionEntry = {
      kind: "credential",
      request,
      conversation: group,
      bot: "b1",
      botName: "Scout",
      detail: "Site key",
      waitingOn: "u1",
    };
    const view = threadView({
      credentials: [request],
      attentionEntries: [entry],
    });

    // The Thread's Card asks the User for a value while off-screen, so its
    // header carries the frameless remaining-count jump link.
    await waitFor(() => expect(view.container.querySelector(".credential")).toBeTruthy());
    const jump = view.getByRole("button", { name: "1 more pending" });
    expect(jump.textContent).toContain("1 more pending");
    expect(view.container.textContent).not.toContain("Waiting");
  });
});

describe("ThreadView stopped Thread row", () => {
  const stoppedActivity: RunActivity = {
    run: "r-stop",
    bot: "b1",
    step: 3,
    actions: [],
    files: [],
    error: null,
    usage: null,
  };
  const actingMessage: Message = {
    ...root,
    id: "m-stop",
    seq: "t1-stop",
    text: "Stop this",
    run: "r-stop",
  };
  const stoppedTitle = () =>
    `${t("chat.activity.stopped.title")} · ${t("chat.activity.stopped.kept")}`;

  it("shows the Thread's stopped Run and offers Continue to its Acting User", async () => {
    const onSend = vi.fn(
      async (_text: string, _files: File[], _route?: MessageRoute) => "sent" as const,
    );
    const retire = vi.fn();
    const view = threadView({
      messages: [root, actingMessage],
      threadStopped: (chat, thread) => (chat === "g1" && thread === "t1" ? stoppedActivity : null),
      onSend,
      retireThreadStoppedForBot: retire,
    });
    await waitFor(() =>
      expect(view.getByRole("button", { name: t("chat.activity.continue") })).toBeTruthy(),
    );
    const button = view.getByRole("button", { name: t("chat.activity.continue") });
    const row = button.closest("article");
    expect(row?.textContent).toContain(stoppedTitle());
    flush(() => fireEvent.click(button));
    await waitFor(() => expect(onSend).toHaveBeenCalled());
    expect(onSend.mock.calls[0]?.[0]).toBe(`@Scout ${t("chat.activity.continuePrompt")}`);
    expect(onSend.mock.calls[0]?.[2]).toEqual({
      mentions: ["b1"],
      replyTo: "t1",
      thread: "t1",
    });
    await waitFor(() => expect(retire).toHaveBeenCalledWith("g1", "t1", "b1"));
  });

  it("keeps the row out of a sibling Thread", async () => {
    const view = threadView({
      messages: [root, actingMessage],
      threadStopped: (chat, thread) => (chat === "g1" && thread === "t1" ? stoppedActivity : null),
    });
    await waitFor(() =>
      expect(view.getByRole("button", { name: t("chat.activity.continue") })).toBeTruthy(),
    );
    view.setThread("t2");
    await waitFor(() =>
      expect(view.queryByRole("button", { name: t("chat.activity.continue") })).toBeNull(),
    );
  });

  it("shows the row to an observer without offering Continue", async () => {
    const view = threadView({
      messages: [root],
      threadStopped: (chat, thread) => (chat === "g1" && thread === "t1" ? stoppedActivity : null),
    });
    await waitFor(() => expect(view.container.textContent).toContain(stoppedTitle()));
    expect(view.queryByRole("button", { name: t("chat.activity.continue") })).toBeNull();
  });

  it("offers Continue to the Acting User when no User Message names the Run", async () => {
    const claimedActivity: RunActivity = { ...stoppedActivity, acting: "u1" };
    const view = threadView({
      messages: [root],
      threadStopped: (chat, thread) => (chat === "g1" && thread === "t1" ? claimedActivity : null),
    });
    await waitFor(() =>
      expect(view.getByRole("button", { name: t("chat.activity.continue") })).toBeTruthy(),
    );
    expect(view.container.textContent).toContain(stoppedTitle());
  });

  it("keeps the observer row when the stopped Run acts for another User", async () => {
    const otherActivity: RunActivity = { ...stoppedActivity, acting: "u2" };
    const view = threadView({
      messages: [root],
      threadStopped: (chat, thread) => (chat === "g1" && thread === "t1" ? otherActivity : null),
    });
    await waitFor(() => expect(view.container.textContent).toContain(stoppedTitle()));
    expect(view.queryByRole("button", { name: t("chat.activity.continue") })).toBeNull();
  });
});

describe("ThreadView copy link feedback", () => {
  it("copies an unbound Thread link from the first menu item and shows one persistent receipt", async () => {
    setSpaceExternalOrigin("https://neha.example");
    const writeText = vi.fn(async (_text: string) => {});
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { writeText },
    });
    const view = threadView({ messages: [root], background: [] });
    await waitFor(() =>
      expect(view.container.querySelector('article[data-message="t1"]')).toBeTruthy(),
    );
    await openThreadMenu(view);
    const items = [
      ...document.querySelectorAll<HTMLButtonElement>('[role="menu"] [role="menuitem"]'),
    ];
    expect(items[0]?.textContent).toContain("Copy link");
    flush(() => fireEvent.click(items[0]!));
    await waitFor(() =>
      expect(writeText).toHaveBeenCalledWith("https://neha.example/?chat=g1&thread=t1"),
    );
    await waitFor(() =>
      expect(document.querySelector("[data-chat-receipt]")?.textContent).toBe("Link copied"),
    );
    expect(document.querySelectorAll('[data-chat-receipt][aria-hidden="true"]')).toHaveLength(1);
    const receiptRow = document.querySelector<HTMLElement>("[data-copy-link-receipt]");
    expect(receiptRow).toBeTruthy();
    expect(within(receiptRow as HTMLElement).getAllByRole("status")).toHaveLength(1);
    expect(within(receiptRow as HTMLElement).getByRole("status").textContent).toBe("Link copied");
  });

  it("shows a persistent failure alert that clears on dismiss or a successful retry", async () => {
    setSpaceExternalOrigin("https://neha.example");
    const writeText = vi.fn(async (_text: string): Promise<void> => {
      throw new Error("denied");
    });
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { writeText },
    });
    const view = threadView({ messages: [root], background: [] });
    await waitFor(() =>
      expect(view.container.querySelector('article[data-message="t1"]')).toBeTruthy(),
    );
    await openThreadMenu(view);
    flush(() =>
      fireEvent.click(
        document.querySelector<HTMLButtonElement>('[data-thread-action="copy-link"]')!,
      ),
    );
    const alert = await waitFor(() => within(document.body).getByRole("alert"));
    expect(alert.textContent).toContain("Copy failed");
    expect(document.querySelector("[data-chat-receipt]")).toBeNull();
    flush(() => fireEvent.click(within(alert).getByRole("button", { name: "Close" })));
    await waitFor(() => expect(within(document.body).queryByRole("alert")).toBeNull());

    await openThreadMenu(view);
    flush(() =>
      fireEvent.click(
        document.querySelector<HTMLButtonElement>('[data-thread-action="copy-link"]')!,
      ),
    );
    const retryAlert = await waitFor(() => within(document.body).getByRole("alert"));
    writeText.mockResolvedValue(undefined);
    flush(() => fireEvent.click(within(retryAlert).getByRole("button", { name: "Try again" })));
    await waitFor(() => expect(within(document.body).queryByRole("alert")).toBeNull());
    expect(document.querySelector("[data-chat-receipt]")?.textContent).toBe("Link copied");
  });
});

describe("ThreadView question dock and editor", () => {
  it("keeps the ordinary composer visible beside one dock and submits a targeted Question decision", async () => {
    const view = threadView({
      messages: [root, questionMessage],
      questions: { q1: question },
    });
    await waitFor(() => expect(view.container.querySelector(".question-dock")).toBeTruthy());
    const composerInput = view.getByRole<HTMLTextAreaElement>("combobox", {
      name: t("group.threads.reply"),
    });
    expect(composerInput.disabled).toBe(false);
    expect(composerInput.closest("[inert]")).toBeNull();
    expect(
      element(view.container, ".thread-view__composer").classList.contains(
        "thread-view__composer--hidden",
      ),
    ).toBe(false);
    expect(view.container.querySelector('.thread-view [data-message="r-question"]')).toBeNull();

    const dock = element<HTMLElement>(view.container, ".question-dock");
    expect(dock.querySelector(".approval__head")).toBeNull();
    expect(dock.textContent).toContain("The Group needs a time.");
    const second = dock.querySelectorAll<HTMLButtonElement>(".question__option")[1];
    if (!second) throw new Error("no second Question option");
    flush(() => fireEvent.click(second));
    await waitFor(() =>
      expect(dock.querySelector('.question__option[aria-pressed="true"]')?.textContent).toContain(
        "20:00",
      ),
    );
    const input = element<HTMLTextAreaElement>(dock, ".question__text");
    flush(() => fireEvent.input(input, { target: { value: "After dinner" } }));
    const answer = [...dock.querySelectorAll<HTMLButtonElement>(".approval__actions button")].find(
      (button) => button.textContent === "Answer",
    );
    if (!answer) throw new Error("no Answer control in the Question dock");
    flush(() => fireEvent.click(answer));
    expect(view.decideQuestion).toHaveBeenCalledWith(question, {
      kind: "answered",
      text: "20:00\nAfter dinner",
      option: 1,
    });
    expect(view.command).not.toHaveBeenCalledWith("message_send", expect.anything());
  });

  it("keeps the deferred wake bar and the composer visible while a question waits", async () => {
    const view = threadView({
      messages: [root, questionMessage],
      questions: { q1: question },
      deferredWakes: [deferredWake({ reason: "Check CI while waiting" })],
    });
    expect(await view.findByText("Check CI while waiting")).toBeTruthy();
    const bar = view.getByRole("status", { name: t("chat.deferredWake.title") });
    expect(bar.closest("[inert]")).toBeNull();
    expect(view.container.querySelector("[inert]")).toBeNull();
    expect(view.getByRole("combobox", { name: t("group.threads.reply") })).toBeTruthy();
  });

  it("keeps the draft and the editable composer when a Question appears mid-typing", async () => {
    const onSend = vi.fn(async () => "sent" as const);
    const view = threadView({
      messages: [root],
      questions: {},
      runOriginOf: (run) => (run === "r1" ? "user" : undefined),
      onSend,
    });
    const input = await waitFor(() =>
      view.getByRole<HTMLTextAreaElement>("combobox", { name: t("group.threads.reply") }),
    );
    await waitFor(() =>
      expect(view.container.querySelector('article[data-message="t1"]')).toBeTruthy(),
    );
    input.focus();
    flush(() => fireEvent.input(input, { target: { value: "half-written reply" } }));
    expect(input.value).toBe("half-written reply");
    const initialForm = input.closest("form");
    if (!initialForm) throw new Error("composer input is not inside a form");
    expect(
      within(initialForm).getByRole<HTMLButtonElement>("button", { name: t("chat.send") }).disabled,
    ).toBe(false);

    flush(() => {
      view.setMessages([root, questionMessage]);
      view.setQuestions({ q1: question });
      view.setGroupMessageVersion((version) => version + 1);
    });
    await waitFor(() => expect(view.getByRole("region", { name: "Pick a time" })).toBeTruthy());
    const stillThere = view.getByRole<HTMLTextAreaElement>("combobox", {
      name: t("group.threads.reply"),
    });
    expect(stillThere).toBe(input);
    expect(stillThere.value).toBe("half-written reply");
    expect(stillThere.disabled).toBe(false);
    expect(stillThere.closest("[inert]")).toBeNull();
    expect(document.activeElement).toBe(stillThere);

    const form = stillThere.closest("form");
    if (!form) throw new Error("composer input is not inside a form");
    const send = within(form).getByRole<HTMLButtonElement>("button", { name: t("chat.send") });
    expect(send.disabled).toBe(true);
    flush(() => fireEvent.submit(form));
    flush(() => fireEvent.keyDown(stillThere, { key: "Enter" }));
    await Promise.resolve();
    expect(onSend).not.toHaveBeenCalled();
    expect(view.command).not.toHaveBeenCalledWith("message_send", expect.anything());
    expect(stillThere.value).toBe("half-written reply");

    flush(() =>
      fireEvent.input(stillThere, { target: { value: "half-written reply, continued" } }),
    );
    expect(stillThere.value).toBe("half-written reply, continued");
  });

  it("keeps the ordinary Thread composer enabled for a background Run's Question", async () => {
    const onSend = vi.fn(async () => "sent" as const);
    const view = threadView({
      messages: [root, questionMessage],
      questions: { q1: question },
      runOriginOf: (run) => (run === "r1" ? "automation" : undefined),
      onSend,
    });
    await waitFor(() => expect(view.getByRole("region", { name: "Pick a time" })).toBeTruthy());
    await waitFor(() =>
      expect(view.container.querySelector('article[data-message="t1"]')).toBeTruthy(),
    );
    const input = view.getByRole<HTMLTextAreaElement>("combobox", {
      name: t("group.threads.reply"),
    });
    flush(() => fireEvent.input(input, { target: { value: "a new instruction" } }));
    const form = input.closest("form");
    if (!form) throw new Error("composer input is not inside a form");
    const send = within(form).getByRole<HTMLButtonElement>("button", { name: t("chat.send") });
    expect(send.disabled).toBe(false);
    flush(() => fireEvent.submit(form));
    await waitFor(() => expect(onSend).toHaveBeenCalled());
    const call = onSend.mock.calls[0] as unknown[] | undefined;
    expect(call?.[0]).toBe("a new instruction");
  });

  it("keeps the ordinary Thread composer blocked while a Question's origin is unknown", async () => {
    const onSend = vi.fn(async () => "sent" as const);
    const view = threadView({
      messages: [root, questionMessage],
      questions: { q1: question },
      runOriginOf: () => undefined,
      onSend,
    });
    await waitFor(() => expect(view.getByRole("region", { name: "Pick a time" })).toBeTruthy());
    const input = view.getByRole<HTMLTextAreaElement>("combobox", {
      name: t("group.threads.reply"),
    });
    flush(() => fireEvent.input(input, { target: { value: "ordinary reply" } }));
    const form = input.closest("form");
    if (!form) throw new Error("composer input is not inside a form");
    const send = within(form).getByRole<HTMLButtonElement>("button", { name: t("chat.send") });
    expect(send.disabled).toBe(true);
    flush(() => fireEvent.submit(form));
    flush(() => fireEvent.keyDown(input, { key: "Enter" }));
    await Promise.resolve();
    expect(onSend).not.toHaveBeenCalled();
    expect(view.command).not.toHaveBeenCalledWith("message_send", expect.anything());
    expect(input.value).toBe("ordinary reply");
  });

  it("keeps the dock draft when folded and requires confirmation before skipping", async () => {
    const view = threadView({
      messages: [root, questionMessage],
      questions: { q1: question },
    });
    await waitFor(() => expect(view.container.querySelector(".question-dock")).toBeTruthy());
    const dock = element<HTMLElement>(view.container, ".question-dock");
    const input = element<HTMLTextAreaElement>(dock, ".question__text");
    flush(() => fireEvent.input(input, { target: { value: "Draft answer" } }));
    const head = element<HTMLButtonElement>(dock, ".question-dock__head");
    flush(() => fireEvent.click(head));
    expect(head.getAttribute("aria-expanded")).toBe("false");
    expect(head.getAttribute("aria-label")).toContain("Has a draft");
    expect(element<HTMLElement>(dock, ".question-dock__body").hidden).toBe(true);
    expect(
      element(view.container, ".thread-view__composer").classList.contains(
        "thread-view__composer--hidden",
      ),
    ).toBe(false);
    expect(
      view.getByRole("combobox", { name: t("group.threads.reply") }).closest("[inert]"),
    ).toBeNull();

    flush(() => fireEvent.click(head));
    expect(element<HTMLTextAreaElement>(dock, ".question__text").value).toBe("Draft answer");
    const skip = [...dock.querySelectorAll<HTMLButtonElement>(".approval__actions button")].find(
      (button) => button.textContent === "Skip",
    );
    if (!skip) throw new Error("no Skip control in the Question dock");
    flush(() => fireEvent.click(skip));
    expect(view.decideQuestion).not.toHaveBeenCalled();
    expect(dock.querySelector(".question-dock__confirm")?.textContent).toContain(
      "Skip without sending an answer?",
    );
    const cancel = [
      ...dock.querySelectorAll<HTMLButtonElement>(".question-dock__confirm button"),
    ][0];
    if (!cancel) throw new Error("no Cancel control for Skip");
    flush(() => fireEvent.click(cancel));
    expect(element<HTMLTextAreaElement>(dock, ".question__text").value).toBe("Draft answer");
    flush(() => fireEvent.click(skip));
    const confirm = [
      ...dock.querySelectorAll<HTMLButtonElement>(".question-dock__confirm button"),
    ].find((button) => button.textContent === "Skip question");
    if (!confirm) throw new Error("no confirmation for skipping");
    flush(() => fireEvent.click(confirm));
    expect(view.decideQuestion).toHaveBeenCalledWith(question, { kind: "skipped" });
  });

  it("docks a Question only when the Space names it answerable", async () => {
    const onRetryQuestions = vi.fn();
    const view = threadView({
      messages: [root, questionMessage],
      questions: { q1: question },
      answerableQuestions: {},
      onRetryQuestions,
    });
    await waitFor(() =>
      expect(view.container.querySelector(".thread-view__question-wait")).toBeTruthy(),
    );
    const waitState = element<HTMLElement>(view.container, ".thread-view__question-wait");
    expect(waitState.textContent).toContain("Bot has a question");
    expect(
      element(view.container, ".thread-view__composer").classList.contains(
        "thread-view__composer--hidden",
      ),
    ).toBe(false);
    fireEvent.click(element<HTMLButtonElement>(waitState, "button"));
    expect(onRetryQuestions).toHaveBeenCalledTimes(1);
    expect(view.container.querySelector(".question-dock")).toBeNull();
    expect(view.container.querySelector(".thread-view .question form")).toBeNull();
  });

  it("posts no ordinary Thread reply before the Thread read answers", async () => {
    let release!: () => void;
    const held = new Promise<void>((resolve) => {
      release = resolve;
    });
    const onSend = vi.fn(async () => "sent" as const);
    const view = threadView({ holdRead: held, onSend });
    const input = await waitFor(() =>
      element<HTMLTextAreaElement>(view.container, ".thread-view .composer__input"),
    );
    fireEvent.input(input, { target: { value: "too early" } });
    fireEvent.submit(element<HTMLFormElement>(view.container, ".thread-view .composer"));
    await Promise.resolve();
    expect(onSend).not.toHaveBeenCalled();
    release();
    await waitFor(() =>
      expect(view.container.querySelector('.thread-view [data-message="t1"]')).toBeTruthy(),
    );
    fireEvent.submit(element<HTMLFormElement>(view.container, ".thread-view .composer"));
    await waitFor(() => expect(onSend).toHaveBeenCalled());
    const call = onSend.mock.calls[0] as unknown[] | undefined;
    expect(call?.[0]).toBe("too early");
    expect(call?.[2]).toMatchObject({ thread: "t1", replyTo: "t1" });
  });

  it("knows a waiting Thread Question from the Group record before the read answers", async () => {
    let release!: () => void;
    const held = new Promise<void>((resolve) => {
      release = resolve;
    });
    const view = threadView({
      holdRead: held,
      messages: [root, questionMessage],
      parentMessages: [root, questionMessage],
      questions: { q1: question },
      answerableQuestions: { q1: "g1" },
    });
    await waitFor(() => expect(view.container.querySelector(".question-dock")).toBeTruthy());
    expect(
      element(view.container, ".thread-view__composer").classList.contains(
        "thread-view__composer--hidden",
      ),
    ).toBe(false);
    release();
    await waitFor(() =>
      expect(view.container.querySelector('.thread-view [data-message="t1"]')).toBeTruthy(),
    );
    expect(view.container.querySelector('.thread-view [data-message="r-question"]')).toBeNull();
  });

  it("does not attribute another Thread's root Question to the open Thread", async () => {
    const otherRoot: Message = {
      ...root,
      id: "t2",
      thread_id: "t2",
      author: { kind: "bot", id: "b1" },
      text: "Root question",
      card: { kind: "question", question: "q-root", input: { text: "Root question" } },
    };
    const rootQuestion: QuestionView = {
      ...question,
      question: "q-root",
      message: "t2",
      input: { text: "Root question" },
    };
    const view = threadView({
      messages: [root],
      parentMessages: [otherRoot],
      questions: { "q-root": rootQuestion },
      answerableQuestions: { "q-root": "g1" },
    });
    await waitFor(() =>
      expect(view.container.querySelector('.thread-view [data-message="t1"]')).toBeTruthy(),
    );
    expect(view.container.querySelector(".question-dock")).toBeNull();
    expect(view.container.querySelector(".thread-view__question-wait")).toBeNull();
    expect(view.container.querySelector(".thread-view .composer__input")).toBeTruthy();
  });

  it("keeps every dock control disabled while another Question decision is in flight", async () => {
    const view = threadView({
      messages: [root, questionMessage],
      questions: { q1: question },
      answerableQuestions: { q1: "g1" },
      decidingQuestion: "q-other",
    });
    await waitFor(() => expect(view.container.querySelector(".question-dock")).toBeTruthy());
    const dock = element<HTMLElement>(view.container, ".question-dock");
    expect(element<HTMLFieldSetElement>(dock, ".question__options").disabled).toBe(true);
    expect(element<HTMLTextAreaElement>(dock, ".question__text").disabled).toBe(true);
    for (const button of dock.querySelectorAll<HTMLButtonElement>(".approval__actions button")) {
      expect(button.disabled).toBe(true);
    }
  });

  it("keeps the Thread composer focused only when an explicit focus request is raised", async () => {
    const view = threadView({ focusRequest: 0 });
    await waitFor(() =>
      expect(view.container.querySelector(".thread-view .composer__input")).toBeTruthy(),
    );
    expect(document.activeElement).not.toBe(
      view.container.querySelector(".thread-view .composer__input"),
    );
  });

  it("shows Stop alone beside a docked Question without a separator", async () => {
    const view = threadView({
      messages: [root, questionMessage],
      questions: { q1: question },
      background: [
        { subagent: "s1", title: "Research", status: "running", run: "sub1", can_stop: true },
      ],
    });
    const row = await waitFor(() => {
      const found = view.container.querySelector<HTMLElement>('[data-jobline="stop"]');
      if (!found) throw new Error("no stop-only jobline");
      return found;
    });
    expect(within(row).getByRole("button", { name: "Stop your work in this thread" })).toBeTruthy();
    expect(row.children).toHaveLength(1);
    expect(row.firstElementChild?.tagName).toBe("BUTTON");
  });

  it("offers the desktop beside/expanded toggle and reports its state", async () => {
    const onToggleWide = vi.fn();
    const view = threadView({ wide: false, onToggleWide });
    const toggle = element<HTMLButtonElement>(view.container, ".thread-view__layout");
    expect(toggle.getAttribute("aria-label")).toBe("Expand Thread");
    expect(toggle.getAttribute("aria-pressed")).toBe("false");
    flush(() => fireEvent.click(toggle));
    expect(onToggleWide).toHaveBeenCalledTimes(1);
    expect(view.getByRole("button", { name: "Close Thread" })).toBeTruthy();
  });
});

it("shows one work row for background work and stops the Thread snapshot only", async () => {
  const view = threadView({
    background: [
      { subagent: "s1", title: "Research", status: "running", run: "sub1", can_stop: true },
      { subagent: "s2", title: "Review", status: "queued", run: "sub2", can_stop: false },
    ],
  });
  const row = await waitFor(() => element<HTMLElement>(view.container, ".chat__jobline--work"));
  expect(row.textContent).toContain("Working…");
  const stop = element<HTMLButtonElement>(row, ".chat__job-stop");
  expect(stop.textContent).toContain("Stop");
  expect(stop.getAttribute("aria-label")).toBe("Stop your work in this thread");
  flush(() => fireEvent.click(stop));
  await waitFor(() =>
    expect(view.command).toHaveBeenCalledWith("subagent_stop", { subagent: "s1" }),
  );
  expect(view.command).not.toHaveBeenCalledWith("subagent_stop", { subagent: "s2" });
  expect(view.command).not.toHaveBeenCalledWith("run_stop", expect.anything());
});

it("keeps the work row state without Stop when the reader cannot stop the work", async () => {
  const view = threadView({
    background: [
      { subagent: "s1", title: "Research", status: "running", run: "sub1", can_stop: false },
    ],
  });
  const row = await waitFor(() => element<HTMLElement>(view.container, ".chat__jobline--work"));
  expect(row.textContent).toContain("Working…");
  expect(row.querySelector(".chat__job-stop")).toBeNull();
});

it("stops the Thread main Run and then any snapshot background work left after its cascade", async () => {
  const active = {
    ...group,
    active_runs: [{ run: "main-1", bot: "b1", thread_id: "t1", status: "running" as const }],
  };
  const refreshed = vi
    .fn<(args?: Record<string, unknown>) => Promise<ThreadSummary[]>>()
    .mockResolvedValueOnce([
      summary("t1", [
        {
          subagent: "s1",
          title: "Research",
          status: "running" as const,
          run: "sub1",
          can_stop: true,
        },
      ]),
      summary("t2", []),
    ])
    .mockResolvedValueOnce([summary("t1", []), summary("t2", [])]);
  const view = threadView({
    group: active,
    messages: [{ ...root, run: "main-1", runs: ["main-1"] }],
    background: [
      { subagent: "s1", title: "Research", status: "running", run: "sub1", can_stop: true },
    ],
    onThreads: refreshed,
  });
  const stop = await waitFor(() => element<HTMLButtonElement>(view.container, ".chat__job-stop"));
  flush(() => fireEvent.click(stop));
  await waitFor(() => expect(view.command).toHaveBeenCalledWith("run_stop", { run: "main-1" }));
  await waitFor(() =>
    expect(view.command).toHaveBeenCalledWith("subagent_stop", { subagent: "s1" }),
  );
  expect(refreshed).toHaveBeenCalled();
  expect(refreshed).toHaveBeenCalledWith({
    group: "g1",
    threads: ["t1"],
    archived: "include",
  });
});

it("does not offer or attempt to stop another member's main Run in a shared Thread", async () => {
  const otherMessage: Message = {
    ...root,
    id: "m-other",
    author: { kind: "user", id: "u2" },
    acting: "u2",
    text: "Please work",
    run: "main-other",
    runs: ["main-other"],
  };
  const active = {
    ...group,
    active_runs: [{ run: "main-other", bot: "b1", thread_id: "t1", status: "running" as const }],
  };
  const passive = threadView({
    group: active,
    messages: [root, otherMessage],
    background: [],
    summaries: [summary("t1", []), summary("t2", [])],
  });
  await waitFor(() => expect(passive.getByRole("combobox")).toBeTruthy());
  expect(
    within(passive.container).queryByRole("button", { name: "Stop your work in this thread" }),
  ).toBeNull();
  expect(passive.container.querySelector('[data-jobline="work"]')).toBeNull();
  expect(passive.command).not.toHaveBeenCalledWith("run_stop", expect.anything());

  const view = threadView({
    group: active,
    messages: [root, otherMessage],
    background: [
      { subagent: "s1", title: "Research", status: "running", run: "sub1", can_stop: true },
    ],
    onThreads: async () => [summary("t1", []), summary("t2", [])],
  });
  const stop = await waitFor(() =>
    within(view.container).getByRole<HTMLButtonElement>("button", {
      name: "Stop your work in this thread",
    }),
  );
  flush(() => fireEvent.click(stop));
  await waitFor(() =>
    expect(view.command).toHaveBeenCalledWith("subagent_stop", { subagent: "s1" }),
  );
  expect(view.command).not.toHaveBeenCalledWith("run_stop", expect.anything());
  await waitFor(() => expect(within(view.container).queryByRole("alert")).toBeNull());
});

it("does not render a queued main Run as Working or offer its Stop", async () => {
  const queuedMessage: Message = {
    ...root,
    run: "main-queued",
    runs: ["main-queued"],
  };
  const workingSummary = { ...summary("t1", []), status: "working" as const };
  const active = {
    ...group,
    active_runs: [{ run: "main-queued", bot: "b1", thread_id: "t1", status: "queued" as const }],
  };
  const view = threadView({
    group: active,
    messages: [queuedMessage],
    background: [],
    summaries: [workingSummary, summary("t2", [])],
  });
  await waitFor(() => expect(view.getByRole("combobox")).toBeTruthy());
  expect(view.container.querySelector('[data-jobline="work"]')).toBeNull();
  expect(
    within(view.container).queryByRole("button", { name: "Stop your work in this thread" }),
  ).toBeNull();
});

it("shows a read-only work line for another member's running main Run on a phone Thread", async () => {
  const otherMessage: Message = {
    ...root,
    id: "m-other",
    author: { kind: "user", id: "u2" },
    acting: "u2",
    text: "Please work",
    run: "main-other",
    runs: ["main-other"],
  };
  const active = {
    ...group,
    active_runs: [{ run: "main-other", bot: "b1", thread_id: "t1", status: "running" as const }],
  };
  const view = threadView({
    mobile: true,
    group: active,
    messages: [root, otherMessage],
    background: [],
    summaries: [summary("t1", []), summary("t2", [])],
  });
  const row = await waitFor(() => element<HTMLElement>(view.container, '[data-jobline="work"]'));
  expect(row.textContent).toContain("Working…");
  expect(row.getAttribute("data-work-tone")).toBe("running");
  expect(row.querySelector("button")).toBeNull();
  expect(row.querySelector(".chat__job-pipe")).toBeNull();
  expect(within(view.container).queryByRole("alert")).toBeNull();
  expect(
    within(view.container).queryByRole("button", { name: "Stop your work in this thread" }),
  ).toBeNull();
});

it("does not show the read-only work line for another member's queued main Run on a phone Thread", async () => {
  const otherMessage: Message = {
    ...root,
    id: "m-other",
    author: { kind: "user", id: "u2" },
    acting: "u2",
    text: "Please work",
    run: "main-other",
    runs: ["main-other"],
  };
  const active = {
    ...group,
    active_runs: [{ run: "main-other", bot: "b1", thread_id: "t1", status: "queued" as const }],
  };
  const workingSummary = { ...summary("t1", []), status: "working" as const };
  const view = threadView({
    mobile: true,
    group: active,
    messages: [root, otherMessage],
    background: [],
    summaries: [workingSummary, summary("t2", [])],
  });
  await waitFor(() =>
    expect(view.container.querySelector('article[data-message="m-other"]')).toBeTruthy(),
  );
  expect(view.container.querySelector('[data-jobline="work"]')).toBeNull();
});

it("does not show the read-only work line for another member's running main Run on desktop", async () => {
  const otherMessage: Message = {
    ...root,
    id: "m-other",
    author: { kind: "user", id: "u2" },
    acting: "u2",
    text: "Please work",
    run: "main-other",
    runs: ["main-other"],
  };
  const active = {
    ...group,
    active_runs: [{ run: "main-other", bot: "b1", thread_id: "t1", status: "running" as const }],
  };
  const view = threadView({
    mobile: false,
    group: active,
    messages: [root, otherMessage],
    background: [],
    summaries: [summary("t1", []), summary("t2", [])],
  });
  await waitFor(() =>
    expect(view.container.querySelector('article[data-message="m-other"]')).toBeTruthy(),
  );
  expect(view.container.querySelector('[data-jobline="work"]')).toBeNull();
});

it("keeps Stop for the reader's own running main Run on a phone Thread", async () => {
  const active = {
    ...group,
    active_runs: [{ run: "main-1", bot: "b1", thread_id: "t1", status: "running" as const }],
  };
  const view = threadView({
    mobile: true,
    group: active,
    messages: [{ ...root, run: "main-1", runs: ["main-1"] }],
    background: [],
    summaries: [summary("t1", []), summary("t2", [])],
  });
  const stop = await waitFor(() =>
    within(view.container).getByRole<HTMLButtonElement>("button", {
      name: "Stop your work in this thread",
    }),
  );
  expect(stop.closest('[data-jobline="work"]')).toBeTruthy();
  expect(view.container.querySelectorAll('[data-jobline="work"]')).toHaveLength(1);
});

it("keeps one Stop control on a phone Thread while a Question waits", async () => {
  stubMatchMedia({ width: 390 });
  const active = {
    ...group,
    active_runs: [{ run: "main-1", bot: "b1", thread_id: "t1", status: "waiting" as const }],
  };
  const view = threadView({
    mobile: true,
    group: active,
    messages: [{ ...root, run: "main-1", runs: ["main-1"] }, questionMessage],
    questions: { q1: question },
    runOriginOf: (run) => (run === "r1" ? "user" : undefined),
    background: [],
    summaries: [{ ...summary("t1", []), status: "waiting" }, summary("t2", [])],
  });
  await waitFor(() => expect(view.getByRole("region", { name: "Pick a time" })).toBeTruthy());
  const field = await waitFor(() =>
    view.getByRole("combobox", { name: t("group.threads.replyPlaceholder") }),
  );
  const form = field.closest("form");
  if (!form) throw new Error("missing Thread composer form");
  expect(form.matches('[class~="composer--a5"]')).toBe(true);
  const stops = within(view.container).getAllByRole<HTMLButtonElement>("button", {
    name: "Stop your work in this thread",
  });
  expect(stops).toHaveLength(1);
  expect(stops[0]?.closest("form")).toBe(form);
  expect(stops[0]?.disabled).toBe(false);
});

it("keeps a stop retryable when the Thread background refresh cannot confirm", async () => {
  const current = summary("t1", [
    { subagent: "s1", title: "Research", status: "running", run: "sub1", can_stop: true },
  ]);
  const refresh = vi
    .fn<(args?: Record<string, unknown>) => Promise<ThreadSummary[]>>()
    .mockRejectedValueOnce(new Error("offline"))
    .mockImplementationOnce(async () => {
      current.background = [];
      return [current, summary("t2", [])];
    });
  const view = threadView({
    background: [
      { subagent: "s1", title: "Research", status: "running", run: "sub1", can_stop: true },
    ],
    summaries: [current, summary("t2", [])],
    onThreads: refresh,
  });
  const stop = await waitFor(() =>
    within(view.container).getByRole<HTMLButtonElement>("button", {
      name: "Stop your work in this thread",
    }),
  );
  flush(() => fireEvent.click(stop));
  const alert = await waitFor(() => within(view.container).getByRole("alert"));
  expect(alert).toBeTruthy();
  expect(view.command).toHaveBeenCalledWith("subagent_stop", { subagent: "s1" });

  const retry = within(alert).getByRole<HTMLButtonElement>("button", { name: "Try again" });
  flush(() => fireEvent.click(retry));
  await waitFor(() => expect(within(view.container).queryByRole("alert")).toBeNull());
  expect(view.command.mock.calls.filter(([name]) => name === "subagent_stop")).toHaveLength(1);
  expect(refresh).toHaveBeenCalledWith({
    group: "g1",
    threads: ["t1"],
    archived: "include",
  });
});

it("turns the work row into a gray approval jump and keeps the card reachable", async () => {
  const pending: GroupApproval = {
    approval: "a-wait",
    run: "sub1",
    bot: "b1",
    chat: "g1",
    thread: "t1",
    subagent_title: "Research",
    acting: "u1",
    action: "act-wait",
    step: 1,
    tool: "shell",
    summary: "shell: ls",
    reason: "rule",
    decided: null,
  };
  const view = threadView({
    background: [
      { subagent: "s1", title: "Research", status: "waiting", run: "sub1", can_stop: true },
    ],
    groupApprovals: [pending],
  });
  const jump = await waitFor(() =>
    element<HTMLButtonElement>(view.container, ".chat__job-approval"),
  );
  expect(jump.textContent).toContain("Approval needed");
  expect(view.container.querySelector(".chat__job-stop")).toBeTruthy();
  flush(() => fireEvent.click(jump));
  await waitFor(() => expect(document.activeElement?.closest("[data-wait-card]")).toBeTruthy());
});

describe("ThreadView background processes", () => {
  it("scopes the pill to the Group container and the open Thread", async () => {
    const view = threadView({
      processes: [
        {
          session_id: "s1",
          computer: "p1",
          bot: "b1",
          status: "running",
          started_at: new Date(Date.now() - 60_000).toISOString(),
          can_inspect: true,
          can_stop: true,
          label: "Test suite",
          command: "bun test",
          cwd: "/workspace/neha/ui",
          pty: true,
        },
        {
          session_id: "s2",
          computer: "p1",
          bot: "b1",
          status: "exited",
          can_inspect: true,
          can_stop: true,
        },
      ],
    });
    await waitFor(() =>
      expect(view.container.querySelector(".thread-view__head .chat__processes")).not.toBeNull(),
    );
    expect(view.container.querySelector(".chat__processes-count")?.textContent).toBe("1");
    expect(view.command).toHaveBeenCalledWith("background_process_list", {
      chat: "g1",
      thread: "t1",
    });
  });

  it("keeps a process's armed Stop in the pill across a live wake", async () => {
    const view = threadView({
      processes: [
        {
          session_id: "s1",
          computer: "p1",
          bot: "b1",
          status: "running",
          started_at: new Date(Date.now() - 60_000).toISOString(),
          can_inspect: true,
          can_stop: true,
          label: "Test suite",
          command: "bun test",
          cwd: "/workspace/neha/ui",
          pty: true,
        },
      ],
    });
    await waitFor(() =>
      expect(view.container.querySelector(".thread-view__head .chat__processes")).not.toBeNull(),
    );
    fireEvent.click(
      element<HTMLButtonElement>(view.container, ".thread-view__head .chat__processes"),
    );
    const panel = await waitFor(() => {
      const found = document.querySelector<HTMLElement>(".chat__processes-panel");
      if (!found) throw new Error("the process panel did not open");
      return found;
    });
    expect(panel.querySelector(".process-name")?.textContent).toBe("Test suite");
    expect(panel.querySelector(".process-expand")).toBeNull();
    expect(panel.querySelector(".process-dialog-open")).toBeNull();
    fireEvent.click(element<HTMLButtonElement>(panel, ".process-stop"));
    await waitFor(() => expect(panel.querySelector(".process-confirm-stop")).not.toBeNull());

    // The Group Thread receives a live wake. The refreshed list carries a new
    // object for the same session; its armed Stop stays in place.
    view.commands.onBackgroundProcessesChanged?.("p1");
    await waitFor(
      () =>
        expect(
          view.command.mock.calls.filter(([name]) => name === "background_process_list").length,
        ).toBeGreaterThanOrEqual(2),
      { timeout: 2000 },
    );
    expect(panel.querySelector(".process-confirm-stop")).not.toBeNull();
    expect(view.command).not.toHaveBeenCalledWith("background_process_inspect", expect.anything());
  });

  it("completes Load earlier cleanly when a live Thread refresh lands in flight", async () => {
    let releaseEarlier!: () => void;
    const earlierGate = new Promise<void>((resolve) => {
      releaseEarlier = resolve;
    });
    const newerReply: Message = {
      ...root,
      id: "r2",
      thread_id: "t1",
      text: "Newest reply",
      seq: "20",
    };
    const olderReply: Message = {
      ...root,
      id: "r1",
      thread_id: "t1",
      text: "Earlier reply",
      seq: "10",
    };
    let liveArrived = false;
    const liveReply: Message = {
      ...root,
      id: "r3",
      thread_id: "t1",
      text: "Live reply",
      seq: "30",
    };
    const view = threadView({
      onRead: async (args) => {
        if (args?.before_seq === "20") {
          await earlierGate;
          return { messages: [olderReply], has_more: false };
        }
        return {
          messages: liveArrived ? [newerReply, liveReply] : [newerReply],
          has_more: true,
          older_cursor: "20",
        };
      },
    });

    await waitFor(() =>
      expect(view.container.querySelector(".chat__load-earlier-btn")).toBeTruthy(),
    );
    const btn = element<HTMLButtonElement>(view.container, ".chat__load-earlier-btn");
    flush(() => fireEvent.click(btn));
    expect(btn.disabled).toBe(true);

    // Trigger a concurrent live refresh while loadEarlier is still in flight.
    liveArrived = true;
    flush(() => view.setGroupMessageVersion((v) => v + 1));
    await waitFor(() => expect(view.container.textContent).toContain("Live reply"));

    // Completing loadEarlier must still prepend the older page and clear loading state.
    releaseEarlier();
    await waitFor(() => expect(view.container.textContent).toContain("Earlier reply"));
    expect(view.container.querySelector(".chat__load-earlier-btn")).toBeNull();
  });
});

describe("ThreadView message bubble menu", () => {
  const reply: Message = {
    ...root,
    id: "r1",
    thread_id: "t1",
    author: { kind: "bot", id: "b1" },
    text: "Found it",
    seq: "r1",
    at: "2026-01-01T09:05:00.000Z",
  };

  function rightClick(target: Element): MouseEvent {
    const event = new MouseEvent("contextmenu", {
      bubbles: true,
      cancelable: true,
      button: 2,
      clientX: 24,
      clientY: 36,
    });
    flush(() => target.dispatchEvent(event));
    return event;
  }

  function labels(): string[] {
    return [...document.querySelectorAll<HTMLButtonElement>("[data-message-menu-action]")].map(
      (item) => item.textContent?.trim() ?? "",
    );
  }

  it("offers reply, promote, and copy on Thread bubbles through the shared message menu", async () => {
    const writeText = vi.fn(async (_text: string) => {});
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { writeText },
    });
    const view = threadView({ messages: [root, reply] });
    await waitFor(() =>
      expect(view.container.querySelector('article[data-message="r1"] .chat__bubble')).toBeTruthy(),
    );

    // The Thread root User bubble replies, promotes, and copies.
    const rootBubble = element<HTMLElement>(
      view.container,
      'article[data-message="t1"] .chat__bubble',
    );
    const rootEvent = rightClick(rootBubble);
    expect(rootEvent.defaultPrevented).toBe(true);
    await waitFor(() => expect(document.querySelector('[data-message-menu="t1"]')).toBeTruthy());
    expect(labels()).toEqual(["Reply to Ada", "Track as Task", "Copy message"]);
    flush(() =>
      fireEvent.click(
        document.querySelector<HTMLButtonElement>('[data-message-menu-action="promote"]')!,
      ),
    );
    await waitFor(() =>
      expect(view.command).toHaveBeenCalledWith(
        "task_promote",
        expect.objectContaining({
          message: "t1",
          state: "in_progress",
          title: "Research this",
        }),
      ),
    );
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeNull());

    // Reply reaches the Thread composer through the same shared menu.
    rightClick(rootBubble);
    await waitFor(() => expect(document.querySelector('[data-message-menu="t1"]')).toBeTruthy());
    flush(() =>
      fireEvent.click(
        document.querySelector<HTMLButtonElement>('[data-message-menu-action="reply"]')!,
      ),
    );
    await waitFor(() =>
      expect(view.container.querySelector(".composer__reply")?.textContent).toContain(
        "Reply to Ada",
      ),
    );

    // A non-root Bot bubble keeps its Bot-only actions and no promote.
    const botBubble = element<HTMLElement>(
      view.container,
      'article[data-message="r1"] .chat__bubble',
    );
    rightClick(botBubble);
    await waitFor(() => expect(document.querySelector('[data-message-menu="r1"]')).toBeTruthy());
    expect(labels()).toEqual(["Reply to Scout", "Copy message", "Copy Markdown"]);
    flush(() =>
      fireEvent.click(
        document.querySelector<HTMLButtonElement>('[data-message-menu-action="copyMarkdown"]')!,
      ),
    );
    await waitFor(() => expect(writeText).toHaveBeenCalledWith("Found it"));
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeNull());

    // The article itself carries no handler; only the bubble opens the menu.
    const article = element<HTMLElement>(view.container, 'article[data-message="t1"]');
    const articleEvent = rightClick(article);
    expect(articleEvent.defaultPrevented).toBe(false);
    expect(document.querySelector("[data-message-menu]")).toBeNull();
  });

  it("does not persist a failure sentence as an explicit Task title when tracking a Thread", async () => {
    const failureRoot: Message = {
      ...root,
      text: "I could not answer: the Provider cut the reply at its output limit",
    };
    const view = threadView({ messages: [failureRoot, reply] });
    const rootBubble = await waitFor(() => view.getByText(failureRoot.text));
    rightClick(rootBubble);
    await waitFor(() => expect(document.querySelector('[data-message-menu="t1"]')).toBeTruthy());
    flush(() =>
      fireEvent.click(
        document.querySelector<HTMLButtonElement>('[data-message-menu-action="promote"]')!,
      ),
    );
    await waitFor(() =>
      expect(view.command).toHaveBeenCalledWith(
        "task_promote",
        expect.objectContaining({ message: "t1", state: "in_progress" }),
      ),
    );
    const promote = view.command.mock.calls.find(([name]) => name === "task_promote");
    expect(promote?.[1]).not.toHaveProperty("title");
  });
});

describe("ThreadView soft summon waits", () => {
  const botReply: Message = {
    ...root,
    id: "r1",
    thread_id: "t1",
    author: { kind: "bot", id: "b1" },
    text: "Pick one",
    seq: "r1",
    at: "2026-01-01T09:05:00.000Z",
  };
  const summon: SummonAttentionItem = {
    summon: "s1",
    message: "r1",
    conversation: "g1",
    conversation_kind: "group",
    thread: "t1",
    bot: "b1",
    run: "r1",
    kind: "decision",
    reason: "Pick a rollout",
    users: [],
    tasks: [],
    waiting_on: "u1",
    created_at: "2026-01-01T09:05:00.000Z",
    seq: "2",
  };

  it("counts a soft summon in the Thread wait jump and focuses its message", async () => {
    const view = threadView({
      messages: [root, botReply],
      attentionSummons: [summon],
    });
    const article = await waitFor(() => {
      const found = view.container.querySelector<HTMLElement>('[data-wait-card="summon:s1"]');
      if (!found) throw new Error("no summon message");
      return found;
    });
    expect(article.querySelector("[data-summon-head]")).toBeTruthy();
    expect(article.textContent).toContain("@you · Decision");
    const jump = await waitFor(() => view.getByRole("button", { name: "1 more pending" }));
    flush(() => fireEvent.click(jump));
    await waitFor(() =>
      expect(document.activeElement?.getAttribute("data-wait-card")).toBe("summon:s1"),
    );
  });

  it("keeps an active root summon out of the phone source collapse and ignores handled summons", async () => {
    const botRoot: Message = {
      ...root,
      author: { kind: "bot", id: "b1" },
      text: "Pick one",
    };
    const rootSummon: SummonAttentionItem = {
      ...summon,
      summon: "s-root",
      message: "t1",
      thread: "t1",
    };
    const mobileView = threadView({
      mobile: true,
      messages: [botRoot],
      attentionSummons: [rootSummon],
    });
    const rootArticle = await waitFor(() => {
      const found = mobileView.container.querySelector<HTMLElement>('article[data-message="t1"]');
      if (!found) throw new Error("no root article");
      return found;
    });
    expect(rootArticle.querySelector("[data-summon-head]")).toBeTruthy();
    cleanup();

    const handledView = threadView({
      messages: [root, botReply],
      attentionSummons: [summon],
      handledSummons: { r1: true },
    });
    await waitFor(() =>
      expect(handledView.container.querySelector('article[data-message="r1"]')).toBeTruthy(),
    );
    expect(handledView.container.querySelector("[data-wait-card]")).toBeNull();
    expect(handledView.container.querySelector("[data-summon-head]")).toBeNull();
    expect(handledView.queryByRole("button", { name: "1 more pending" })).toBeNull();
  });

  it("shows the phone WaitJump bar above the composer and focuses the summon message", async () => {
    const view = threadView({
      mobile: true,
      messages: [root, botReply],
      attentionSummons: [summon],
    });
    const jump = await waitFor(() => view.getByRole("button", { name: "1 more pending" }));
    expect(jump.closest("[data-offscreen-wait]")).toBeTruthy();
    flush(() => fireEvent.click(jump));
    await waitFor(() =>
      expect(document.activeElement?.getAttribute("data-wait-card")).toBe("summon:s1"),
    );
  });

  it("renders a verified human mention chip in a Thread reply", async () => {
    const mentionReply: Message = {
      ...root,
      id: "r-mention",
      thread_id: "t1",
      author: { kind: "user", id: "u2" },
      text: "请@Ada看一下",
      mentions: ["u1"],
      seq: "r-mention",
      at: "2026-01-01T09:06:00.000Z",
    };
    const view = threadView({
      messages: [root, mentionReply],
      users: [{ id: "u2", display_name: "Lin" } as User],
    });
    const article = await waitFor(() => {
      const found = view.container.querySelector<HTMLElement>('article[data-message="r-mention"]');
      if (!found) throw new Error("no reply article");
      return found;
    });
    const chip = article.querySelector('[data-mention-kind="user"]');
    expect(chip?.textContent).toBe("@Ada");
  });
});

describe("ThreadView active Run attribution via GroupRunSummary.thread_id", () => {
  it("shows Approvals, Credentials, and Activities for active Runs matching this Thread without leaking sibling Threads", async () => {
    const groupWithActiveRuns: Group = {
      ...group,
      status: "working",
      active_runs: [
        { run: "wake-t1", bot: "b1", thread_id: "t1", status: "running" },
        { run: "wake-t2", bot: "b1", thread_id: "t2", status: "running" },
      ],
    };
    const view = threadView({
      group: groupWithActiveRuns,
      background: [],
      groupApprovals: [
        {
          approval: "ap-t1",
          run: "wake-t1",
          chat: "g1",
          bot: "b1",
          acting: "u1",
          action: "act-t1",
          step: 1,
          tool: "shell",
          summary: "shell: cargo test thread-1",
          reason: "rule",
        },
        {
          approval: "ap-t2",
          run: "wake-t2",
          chat: "g1",
          bot: "b1",
          acting: "u1",
          action: "act-t2",
          step: 1,
          tool: "shell",
          summary: "shell: cargo check thread-2",
          reason: "rule",
        },
      ],
      credentials: [
        {
          request: "cred-t1",
          run: "wake-t1",
          chat: "g1",
          bot: "b1",
          kind: "secret",
          name: "thread-one-token",
          label: "Thread One Token",
          purpose: "Needed for Thread 1",
          saved: false,
          declined: false,
        },
        {
          request: "cred-t2",
          run: "wake-t2",
          chat: "g1",
          bot: "b1",
          kind: "secret",
          name: "thread-two-token",
          label: "Thread Two Token",
          purpose: "Needed for Thread 2",
          saved: false,
          declined: false,
        },
      ],
      activities: [
        {
          run: "wake-t1",
          bot: "b1",
          step: 3,
          actions: [
            {
              action: "a1",
              step: 3,
              tool: "shell",
              server: null,
              computer: null,
              status: "running",
              error: null,
              image: null,
              summary: "Inspecting Thread 1 logs",
            } as RunActivity["actions"][number],
          ],
          files: [],
          error: null,
          usage: null,
        },
        {
          run: "wake-t2",
          bot: "b1",
          step: 9,
          actions: [
            {
              action: "a2",
              step: 9,
              tool: "shell",
              server: null,
              computer: null,
              status: "running",
              error: null,
              image: null,
              summary: "Inspecting Thread 2 logs",
            } as RunActivity["actions"][number],
          ],
          files: [],
          error: null,
          usage: null,
        },
      ],
    });

    await waitFor(() => expect(view.container.querySelector(".approval")).toBeTruthy());
    expect(view.container.textContent).toContain("Thread One Token");
    expect(view.container.textContent).not.toContain("cargo check thread-2");
    expect(view.container.textContent).not.toContain("Thread Two Token");

    // Activity rows for the Thread's own Run appear when no request replaces
    // the work row, and still exclude the sibling Thread's Run.
    const activityOnly = threadView({
      group: groupWithActiveRuns,
      background: [],
      activities: [
        {
          run: "wake-t1",
          bot: "b1",
          step: 3,
          actions: [
            {
              action: "a1",
              step: 3,
              tool: "shell",
              server: null,
              computer: null,
              status: "running",
              error: null,
              image: null,
              summary: "Inspecting Thread 1 logs",
            } as RunActivity["actions"][number],
          ],
          files: [],
          error: null,
          usage: null,
        },
        {
          run: "wake-t2",
          bot: "b1",
          step: 9,
          actions: [
            {
              action: "a2",
              step: 9,
              tool: "shell",
              server: null,
              computer: null,
              status: "running",
              error: null,
              image: null,
              summary: "Inspecting Thread 2 logs",
            } as RunActivity["actions"][number],
          ],
          files: [],
          error: null,
          usage: null,
        },
      ],
    });
    await waitFor(() => expect(activityOnly.container.textContent).toContain("Step 3"));
    const liveCard = activityOnly.container.querySelector<HTMLElement>(".chat__live .activity");
    expect(liveCard?.getAttribute("data-run")).toBe("wake-t1");
    expect(activityOnly.container.querySelector('[data-run="wake-t2"]')).toBeNull();
    expect(activityOnly.container.textContent).not.toContain("Step 9");
  });
});

describe("ThreadView Task bar and archived Group", () => {
  it("hides the deferred wake bar when the Group or Thread is archived", async () => {
    const active = threadView({
      summaries: [summary("t1", [])],
      deferredWakes: [deferredWake({ reason: "Active thread wake" })],
    });
    expect(await active.findByText("Active thread wake")).toBeTruthy();
    expect(active.getByRole("status", { name: t("chat.deferredWake.title") })).toBeTruthy();
    active.unmount();

    const archivedSummary = summary("t1", []);
    archivedSummary.thread.archived_at = "2026-01-02T00:00:00.000Z";
    const archivedThread = threadView({
      summaries: [archivedSummary],
      deferredWakes: [deferredWake({ reason: "Archived thread wake" })],
    });
    await waitFor(() =>
      expect(archivedThread.container.querySelector('article[data-message="t1"]')).toBeTruthy(),
    );
    await Promise.resolve();
    expect(archivedThread.queryByRole("status", { name: t("chat.deferredWake.title") })).toBeNull();
    archivedThread.unmount();

    const archivedGroup = threadView({
      group: { ...group, archived: true },
      background: [],
      messages: [root],
      deferredWakes: [deferredWake({ reason: "Archived group wake" })],
    });
    await waitFor(() =>
      expect(archivedGroup.container.querySelector('article[data-message="t1"]')).toBeTruthy(),
    );
    await Promise.resolve();
    expect(archivedGroup.queryByRole("status", { name: t("chat.deferredWake.title") })).toBeNull();
  });

  it("shows the archived banner and unarchives from the quiet action", async () => {
    const archived = summary("t1", []);
    archived.thread.archived_at = "2026-01-02T00:00:00.000Z";
    const view = threadView({ summaries: [archived, summary("t2", [])] });
    view.command.mockImplementation(async (name: string, args?: Record<string, unknown>) => {
      if (name === "background_process_list") return { sessions: [] };
      if (name === "conversation_read") return { messages: [root], has_more: false };
      if (name === "thread_archive") {
        return { chat: args?.chat, thread: args?.thread, archived: args?.archived };
      }
      throw new Error(`unexpected command ${name}`);
    });
    await waitFor(() =>
      expect(view.container.textContent).toContain(
        "Archived · Sending a new message restores it to the list",
      ),
    );
    await waitFor(() =>
      expect(view.container.querySelector('article[data-message="t1"]')).toBeTruthy(),
    );
    const unarchive = view.getByRole<HTMLButtonElement>("button", { name: "Unarchive" });
    expect(unarchive.className).toContain("btn--quiet");
    flush(() => fireEvent.click(unarchive));
    await waitFor(() =>
      expect(view.command).toHaveBeenCalledWith("thread_archive", {
        chat: "g1",
        thread: "t1",
        archived: false,
      }),
    );
    expect(view.queryByRole("button", { name: "Track on Board" })).toBeNull();
  });

  it("clears the archived banner silently after a human reply restores the Thread", async () => {
    const archived = summary("t1", []);
    archived.thread.archived_at = "2026-01-02T00:00:00.000Z";
    const onTaskChanged = vi.fn();
    const onSend = vi.fn(async () => "sent" as const);
    const view = threadView({
      summaries: [archived, summary("t2", [])],
      onSend,
      onTaskChanged,
    });
    await waitFor(() =>
      expect(view.container.textContent).toContain(
        "Archived · Sending a new message restores it to the list",
      ),
    );
    await waitFor(() =>
      expect(view.container.querySelector('article[data-message="t1"]')).toBeTruthy(),
    );
    const input = await waitFor(() => view.getByRole<HTMLTextAreaElement>("combobox"));
    fireEvent.input(input, { target: { value: "Back again" } });
    flush();
    const form = input.closest("form");
    if (!form) throw new Error("composer input is not inside a form");
    fireEvent.submit(form);
    await waitFor(() => expect(onSend).toHaveBeenCalled());
    await waitFor(() => expect(onTaskChanged).toHaveBeenCalledTimes(1));
    await waitFor(() =>
      expect(view.container.textContent).not.toContain(
        "Archived · Sending a new message restores it to the list",
      ),
    );
  });

  it("keeps a local archive while the server state is unknown and follows a remote restore", async () => {
    const [summaries, setSummaries] = createSignal([summary("t1", []), summary("t2", [])]);
    const view = threadView({ summaries });
    view.command.mockImplementation(async (name: string, args?: Record<string, unknown>) => {
      if (name === "background_process_list") return { sessions: [] };
      if (name === "conversation_read") return { messages: [root], has_more: false };
      if (name === "thread_archive") {
        return { chat: args?.chat, thread: args?.thread, archived: args?.archived };
      }
      throw new Error(`unexpected command ${name}`);
    });
    await waitFor(() =>
      expect(view.container.querySelector('article[data-message="t1"]')).toBeTruthy(),
    );
    const archive = await waitFor(() =>
      view.getByRole<HTMLButtonElement>("button", { name: "Archive" }),
    );
    flush(() => fireEvent.click(archive));
    await waitFor(() =>
      expect(view.command).toHaveBeenCalledWith("thread_archive", {
        chat: "g1",
        thread: "t1",
        archived: true,
      }),
    );
    await waitFor(() =>
      expect(view.container.textContent).toContain(
        "Archived · Sending a new message restores it to the list",
      ),
    );

    // The active list drops the archived Thread before archivedThreads is
    // loaded: the server state is unknown, so the local archive stays visible.
    flush(() => setSummaries([summary("t2", [])]));
    await Promise.resolve();
    expect(view.container.textContent).toContain(
      "Archived · Sending a new message restores it to the list",
    );

    // A remote restore brings it back into the active list; the known false
    // state clears the local override.
    flush(() => setSummaries([summary("t1", []), summary("t2", [])]));
    await waitFor(() =>
      expect(view.container.textContent).not.toContain(
        "Archived · Sending a new message restores it to the list",
      ),
    );
  });

  it("hides the archive action for a working or waiting ordinary Thread", async () => {
    for (const status of ["working", "waiting"] as const) {
      const view = threadView({
        summaries: [{ ...summary("t1", []), status }, summary("t2", [])],
      });
      await waitFor(() =>
        expect(view.container.querySelector('article[data-message="t1"]')).toBeTruthy(),
      );
      expect(view.queryByRole("button", { name: "Archive" }), status).toBeNull();
      view.unmount();
    }
  });

  it("hides the archive action from a read-only member who initiated the Thread", async () => {
    const readGroup: Group = {
      ...group,
      owner: "u2",
      members: [{ member: { kind: "user", id: "u1" }, role: "read" }],
    };
    const view = threadView({
      group: readGroup,
      summaries: [summary("t1", []), summary("t2", [])],
    });
    await waitFor(() =>
      expect(view.container.querySelector('article[data-message="t1"]')).toBeTruthy(),
    );
    expect(view.queryByRole("button", { name: "Archive" })).toBeNull();
  });

  it("derives one status in the desktop head for normal states, with no independent task bar", async () => {
    const cases: Array<{
      task: TaskView;
      label: string;
      icon?: string;
      quiet?: boolean;
    }> = [
      { task: taskOf({ state: "in_progress" }), label: "In progress" },
      {
        task: taskOf({ state: "claimed", active_run: "run-1", claimed_by: "b1" }),
        label: "Working",
        icon: "play",
      },
      { task: taskOf({ state: "completed" }), label: "Completed", icon: "check", quiet: true },
      { task: taskOf({ state: "waiting" }), label: "Waiting", icon: "clock" },
      { task: taskOf({ state: "ready" }), label: "Ready" },
      { task: taskOf({ state: "canceled" }), label: "Canceled", quiet: true },
    ];
    for (const entry of cases) {
      const view = threadView({ tasks: [entry.task], background: [] });
      const status = await waitFor(() => {
        const found = view.container.querySelector<HTMLElement>('[data-thread-task="task-1"]');
        if (!found) throw new Error("no task status");
        return found;
      });
      expect(status.classList.contains("thread-task-status")).toBe(true);
      expect(status.closest("header")).toBeTruthy();
      expect(view.container.querySelector("[data-kind]")).toBeNull();
      expect(view.getAllByText(entry.label)).toHaveLength(1);
      if (entry.icon !== undefined) {
        expect(status.querySelector(`use[href='/sprite.svg#i-${entry.icon}']`)).toBeTruthy();
      } else {
        expect(status.querySelector("use")).toBeNull();
      }
      expect(status.classList.contains("thread-task-status--quiet")).toBe(entry.quiet === true);
      cleanup();
    }
  });

  it("retries failed Tasks directly with task_reopen and reopens completed Tasks from the menu", async () => {
    const completed = threadView({ tasks: [taskOf({ state: "completed" })], background: [] });
    const completedStatus = await waitFor(() => {
      const found = completed.container.querySelector<HTMLElement>('[data-thread-task="task-1"]');
      if (!found) throw new Error("no completed status");
      return found;
    });
    expect(completedStatus.textContent).toContain("Completed");
    expect(within(completedStatus).queryByRole("button")).toBeNull();
    await openThreadMenu(completed);
    expect(taskMenuActionIds()).toEqual(["copy-link", "reopen", "edit", "archive", "history"]);
    flush(() => fireEvent.click(taskMenuItem("reopen")));
    await waitFor(() =>
      expect(completed.command).toHaveBeenCalledWith("task_set_state", {
        task: "task-1",
        state: "in_progress",
      }),
    );
    expect(completed.command).not.toHaveBeenCalledWith("task_reopen", expect.anything());
    cleanup();

    const failed = threadView({
      tasks: [taskOf({ state: "failed", state_reason: "Preview link expired" })],
      background: [],
    });
    const failedRow = await waitFor(() => {
      const found = failed.container.querySelector<HTMLElement>("[data-kind]");
      if (!found) throw new Error("no failed notice row");
      return found;
    });
    expect(failedRow.dataset.kind).toBe("notice");
    expect(failedRow.textContent).toContain("Preview link expired");
    const retry = within(failedRow).getByRole("button", { name: "Retry" });
    expect(retry.className).toContain("btn--primary");
    expect(retry.querySelector("button")).toBeNull();
    flush(() => fireEvent.click(retry));
    await waitFor(() =>
      expect(failed.command).toHaveBeenCalledWith("task_reopen", { task: "task-1" }),
    );
    expect(failed.command).not.toHaveBeenCalledWith("task_set_state", expect.anything());
    cleanup();

    const canceled = threadView({ tasks: [taskOf({ state: "canceled" })], background: [] });
    await waitFor(() =>
      expect(canceled.container.querySelector('[data-thread-task="task-1"]')).toBeTruthy(),
    );
    await openThreadMenu(canceled);
    expect(taskMenuActionIds()).toEqual(["copy-link", "edit", "archive", "history"]);
    expect(
      document.querySelector('[data-task-menu-action="retry"], [data-task-menu-action="reopen"]'),
    ).toBeNull();
  });

  it("continues a failed or stalled in_progress Task with a mentioned Group reply", async () => {
    const onSend = vi.fn(async () => "sent" as const);
    const failed = threadView({
      messages: [root],
      background: [],
      tasks: [taskOf({ state: "in_progress" })],
      summaries: [{ ...summary("t1", []), status: "failed" }, summary("t2", [])],
      onSend,
    });
    const failedRow = await waitFor(() => {
      const found = failed.container.querySelector<HTMLElement>("[data-kind]");
      if (!found) throw new Error("no failed notice row");
      return found;
    });
    expect(failedRow.textContent).toContain("Run failed");
    const input = await waitFor(() => failed.getByRole<HTMLTextAreaElement>("combobox"));
    flush(() => fireEvent.input(input, { target: { value: "keep this draft" } }));
    expect(input.value).toBe("keep this draft");
    const primary = within(failedRow).getByRole("button", { name: "Continue" });
    expect(primary.className).toContain("btn--primary");
    flush(() => fireEvent.click(primary));
    await waitFor(() => expect(onSend).toHaveBeenCalled());
    const call = onSend.mock.calls[0] as unknown[] | undefined;
    expect(call?.[0]).toBe("@Scout Continue");
    expect(call?.[2]).toMatchObject({
      mentions: ["b1"],
      thread: "t1",
      replyTo: "t1",
    });
    // The press is not an optimistic state change: the failure stays until a read says otherwise.
    expect(failed.container.querySelector("[data-kind]")?.textContent).toContain("Run failed");
    expect(input.value).toBe("keep this draft");
    cleanup();

    const stalled = summary("t1", []);
    stalled.thread.last_activity = new Date(Date.now() - 2 * 3_600_000).toISOString();
    const quietView = threadView({
      messages: [root],
      background: [],
      tasks: [taskOf({ state: "in_progress" })],
      summaries: [stalled, summary("t2", [])],
      onSend,
    });
    const quietRow = await waitFor(() => {
      const found = quietView.container.querySelector<HTMLElement>("[data-kind]");
      if (!found) throw new Error("no stalled notice row");
      return found;
    });
    expect(quietRow.textContent).toContain("Not running · 2h ago");
    const quiet = within(quietRow).getByRole("button", { name: "Continue" });
    expect(quiet.className).toContain("btn--quiet");
    cleanup();

    const reader = {
      id: "u2",
      display_name: "Rae",
      is_admin: false,
      role: "member",
    } as Account;
    const readGroup: Group = {
      ...group,
      members: [
        { member: { kind: "user", id: "u1" }, role: "manage" },
        { member: { kind: "user", id: "u2" }, role: "read" },
        { member: { kind: "bot", id: "b1" }, role: "post" },
      ],
    };
    const readOnly = threadView({
      account: reader,
      group: readGroup,
      messages: [root],
      background: [],
      tasks: [taskOf({ state: "in_progress" })],
      summaries: [{ ...summary("t1", []), status: "failed" }, summary("t2", [])],
    });
    const readOnlyRow = await waitFor(() => {
      const found = readOnly.container.querySelector<HTMLElement>("[data-kind]");
      if (!found) throw new Error("no failed notice row for a read-only reader");
      return found;
    });
    expect(readOnlyRow.textContent).toContain("Run failed");
    expect(within(readOnlyRow).queryByRole("button", { name: "Continue" })).toBeNull();
    cleanup();

    const archived = threadView({
      group: { ...group, archived: true },
      messages: [root],
      background: [],
      tasks: [taskOf({ state: "in_progress" })],
      summaries: [{ ...summary("t1", []), status: "failed" }, summary("t2", [])],
    });
    const archivedRow = await waitFor(() => {
      const found = archived.container.querySelector<HTMLElement>("[data-kind]");
      if (!found) throw new Error("no failed notice row for an archived Group");
      return found;
    });
    expect(archivedRow.textContent).toContain("Run failed");
    expect(within(archivedRow).queryByRole("button", { name: "Continue" })).toBeNull();
    cleanup();

    const waitingSend = vi.fn(async () => "sent" as const);
    const waiting = threadView({
      messages: [root, questionMessage],
      background: [],
      tasks: [taskOf({ state: "in_progress" })],
      summaries: [{ ...summary("t1", []), status: "failed" }, summary("t2", [])],
      onSend: waitingSend,
    });
    const waitingRow = await waitFor(() => {
      const found = waiting.container.querySelector<HTMLElement>("[data-kind]");
      if (!found) throw new Error("no failed notice row while a question waits");
      return found;
    });
    expect(waitingRow.textContent).toContain("Run failed");
    const blocked = within(waitingRow).getByRole<HTMLButtonElement>("button", {
      name: "Continue",
    });
    expect(blocked.disabled).toBe(true);
    flush(() => fireEvent.click(blocked));
    await Promise.resolve();
    expect(waitingSend).not.toHaveBeenCalled();
  });

  it("completes directly with no active Run and confirms with an active Run or blocked work", async () => {
    const idle = threadView({ tasks: [taskOf({ state: "in_progress" })], background: [] });
    await waitFor(() =>
      expect(idle.container.querySelector('[data-thread-task="task-1"]')).toBeTruthy(),
    );
    await openThreadMenu(idle);
    flush(() => fireEvent.click(taskMenuItem("complete")));
    await waitFor(() =>
      expect(idle.command).toHaveBeenCalledWith("task_complete", { task: "task-1" }),
    );
    expect(document.querySelector('[role="alertdialog"]')).toBeNull();
    cleanup();

    const running = threadView({
      tasks: [taskOf({ state: "claimed", active_run: "run-1", claimed_by: "b1" })],
      background: [],
    });
    await waitFor(() =>
      expect(running.container.querySelector('[data-thread-task="task-1"]')).toBeTruthy(),
    );
    await openThreadMenu(running);
    flush(() => fireEvent.click(taskMenuItem("complete")));
    const dialog = await waitFor(() => {
      const found = document.querySelector<HTMLElement>('[role="alertdialog"]');
      if (!found) throw new Error("no complete confirmation");
      return found;
    });
    expect(dialog.textContent).toContain("Mark complete?");
    expect(dialog.textContent).toContain(
      "This task is still in progress. Marking it complete will stop work on it.",
    );
    expect(running.command).not.toHaveBeenCalledWith("task_complete", expect.anything());
    const cancelButton = dialogFooterButton(dialog, "Cancel");
    expect(document.activeElement).toBe(cancelButton);
    flush(() => expect(closeShortcutLayer()).toBe(true));
    await waitFor(() => expect(document.querySelector('[role="alertdialog"]')).toBeNull());
    expect(running.command).not.toHaveBeenCalledWith("task_complete", expect.anything());
    await openThreadMenu(running);
    flush(() => fireEvent.click(taskMenuItem("complete")));
    const again = await waitFor(() => {
      const found = document.querySelector<HTMLElement>('[role="alertdialog"]');
      if (!found) throw new Error("no complete confirmation");
      return found;
    });
    flush(() => fireEvent.click(dialogFooterButton(again, "Mark complete")));
    await waitFor(() =>
      expect(running.command).toHaveBeenCalledWith("task_complete", { task: "task-1" }),
    );
    await waitFor(() => expect(document.querySelector('[role="alertdialog"]')).toBeNull());
    cleanup();

    const blocked = threadView({
      tasks: [taskOf({ state: "blocked", active_run: "run-1", state_reason: "Waiting on owner" })],
      background: [],
    });
    const row = await waitFor(() => {
      const found = blocked.container.querySelector<HTMLElement>("[data-kind]");
      if (!found) throw new Error("no blocked notice row");
      return found;
    });
    expect(row.querySelector("[data-task-status]")?.textContent).toContain("Needs attention");
    expect(row.textContent).toContain("Waiting on owner");
    expect(blocked.queryByText("Working")).toBeNull();
    await openThreadMenu(blocked);
    flush(() => fireEvent.click(taskMenuItem("complete")));
    const blockedDialog = await waitFor(() => {
      const found = document.querySelector<HTMLElement>('[role="alertdialog"]');
      if (!found) throw new Error("no blocked completion confirmation");
      return found;
    });
    expect(blocked.command).not.toHaveBeenCalledWith("task_complete", expect.anything());
    flush(() => fireEvent.click(dialogFooterButton(blockedDialog, "Mark complete")));
    await waitFor(() =>
      expect(blocked.command).toHaveBeenCalledWith("task_complete", { task: "task-1" }),
    );
  });

  it("opens State history from the More menu, loads it once, refreshes on changed_seq, and shows the empty state", async () => {
    const firstHistory = [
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
    ];
    let currentTask: TaskView = taskOf({ state_history: firstHistory });
    const view = threadView({ tasks: [currentTask], background: [] });
    let showCalls = 0;
    view.command.mockImplementation(async (name: string, args?: Record<string, unknown>) => {
      if (name === "background_process_list") return { sessions: [] };
      if (name === "conversation_read") return { messages: [root], has_more: false };
      if (name === "task_show") {
        showCalls += 1;
        expect(args).toEqual({ task: "task-1" });
        return currentTask;
      }
      throw new Error(`unexpected command ${name}`);
    });
    await waitFor(() =>
      expect(view.container.querySelector('[data-thread-task="task-1"]')).toBeTruthy(),
    );
    expect(showCalls).toBe(0);

    let dialog = await openTaskHistory(view);
    await waitFor(() => expect(showCalls).toBe(1));
    await waitFor(() =>
      expect(dialog.textContent).toContain("Resumed automatically after your reply"),
    );
    expect(dialog.textContent).toContain("Runtime");
    expect(dialog.textContent).toContain("Scout");
    expect(dialog.textContent).toContain("You");
    expect(dialog.textContent).toContain("Waiting on owner D1–D2");
    const creationRow = dialog.querySelector('[data-history-seq="1"]');
    expect(creationRow?.textContent).toContain("Runtime");
    expect(creationRow?.textContent).not.toContain("Member");
    expect(creationRow?.textContent).not.toContain("undefined");
    closeTaskHistory(dialog);
    await waitFor(() =>
      expect(document.querySelector('[data-task-history-dialog="true"]')).toBeNull(),
    );

    // Reopening with the same changed_seq reuses the loaded timeline.
    dialog = await openTaskHistory(view);
    await Promise.resolve();
    expect(showCalls).toBe(1);
    closeTaskHistory(dialog);
    await waitFor(() =>
      expect(document.querySelector('[data-task-history-dialog="true"]')).toBeNull(),
    );

    // A changed_seq while closed does not fetch; the next open refreshes once.
    currentTask = {
      ...taskOf({ changed_seq: "2" }),
      state_history: [
        ...firstHistory,
        {
          seq: "5",
          at: "2026-01-01T09:20:00.000Z",
          from: "in_progress" as const,
          to: "completed" as const,
          source: "bot" as const,
          actor: "b1",
          reason: "Delivered",
        },
      ],
    };
    flush(() => view.setTasks([currentTask]));
    await Promise.resolve();
    expect(showCalls).toBe(1);
    dialog = await openTaskHistory(view);
    await waitFor(() => expect(showCalls).toBe(2));
    await waitFor(() => expect(dialog.textContent).toContain("Delivered"));

    // A changed_seq while open refreshes the open layer once.
    currentTask = {
      ...taskOf({ changed_seq: "3" }),
      state_history: [
        ...(currentTask.state_history ?? []),
        {
          seq: "6",
          at: "2026-01-01T09:25:00.000Z",
          from: "completed" as const,
          to: "in_progress" as const,
          source: "user" as const,
          actor: "u1",
          reason: "Follow up",
        },
      ],
    };
    flush(() => view.setTasks([currentTask]));
    await waitFor(() => expect(showCalls).toBe(3));
    await waitFor(() => expect(dialog.textContent).toContain("Follow up"));
    closeTaskHistory(dialog);
    await waitFor(() =>
      expect(document.querySelector('[data-task-history-dialog="true"]')).toBeNull(),
    );

    // A pre-timeline Task degrades to the empty state.
    currentTask = taskOf({ changed_seq: "4" });
    flush(() => view.setTasks([currentTask]));
    dialog = await openTaskHistory(view);
    await waitFor(() => expect(showCalls).toBe(4));
    await waitFor(() => expect(dialog.textContent).toContain("No state changes recorded yet."));
    expect(dialog.textContent).not.toContain("undefined");
  });

  it("shows a history read error in a Banner and retries only task_show", async () => {
    const task = taskOf();
    let showCalls = 0;
    const view = threadView({ tasks: [task], background: [] });
    view.command.mockImplementation(async (name: string) => {
      if (name === "background_process_list") return { sessions: [] };
      if (name === "conversation_read") return { messages: [root], has_more: false };
      if (name === "task_show") {
        showCalls += 1;
        if (showCalls === 1) throw new ProtocolError("unavailable", "timeline offline");
        return {
          ...task,
          state_history: [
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
              to: "blocked" as const,
              source: "bot" as const,
              actor: "b1",
              reason: "Recovered reason",
            },
          ],
        };
      }
      throw new Error(`unexpected command ${name}`);
    });
    await waitFor(() =>
      expect(view.container.querySelector('[data-thread-task="task-1"]')).toBeTruthy(),
    );
    const dialog = await openTaskHistory(view);
    await waitFor(() => expect(showCalls).toBe(1));
    const alert = await waitFor(() => {
      const found = within(dialog).queryByRole("alert");
      if (!found) throw new Error("no history error banner");
      return found;
    });
    expect(alert.textContent).not.toBe("");
    expect(dialog.textContent).not.toContain("Recovered reason");
    expect(view.command).not.toHaveBeenCalledWith("task_reopen", expect.anything());
    flush(() => fireEvent.click(within(dialog).getByRole("button", { name: "Retry" })));
    await waitFor(() => expect(showCalls).toBe(2));
    await waitFor(() => expect(dialog.textContent).toContain("Recovered reason"));
    expect(within(dialog).queryByRole("alert")).toBeNull();
    expect(view.command).not.toHaveBeenCalledWith("task_reopen", expect.anything());
    expect(view.command).not.toHaveBeenCalledWith("task_set_state", expect.anything());
  });

  it("drops an in-flight history response after switching Threads", async () => {
    const task1 = taskOf({ title: "First thread" });
    const task2 = taskOf({
      task: "task-2",
      root_message: "t2",
      thread: "t2",
      title: "Second thread",
    });
    const historyWith = (reason: string) => [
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
        to: "blocked" as const,
        source: "bot" as const,
        actor: "b1",
        reason,
      },
    ];
    let resolveOld: ((value: TaskView) => void) | undefined;
    let showCalls = 0;
    const view = threadView({ tasks: [task1, task2], background: [] });
    view.command.mockImplementation(async (name: string, args?: Record<string, unknown>) => {
      if (name === "background_process_list") return { sessions: [] };
      if (name === "conversation_read") {
        if (args?.thread === "t2") {
          return {
            messages: [{ ...root, id: "t2", thread_id: "t2", text: "Second thread" }],
            has_more: false,
          };
        }
        return { messages: [root], has_more: false };
      }
      if (name === "task_show") {
        showCalls += 1;
        if (args?.task === "task-1") {
          if (showCalls === 1) {
            return await new Promise<TaskView>((resolve) => {
              resolveOld = resolve;
            });
          }
          return { ...task1, state_history: historyWith("Fresh first thread reason") };
        }
        if (args?.task === "task-2") {
          return { ...task2, state_history: historyWith("Second thread reason") };
        }
      }
      throw new Error(`unexpected command ${name}`);
    });
    await waitFor(() =>
      expect(view.container.querySelector('[data-thread-task="task-1"]')).toBeTruthy(),
    );
    const dialog1 = await openTaskHistory(view);
    await waitFor(() => expect(showCalls).toBe(1));

    flush(() => view.setThread("t2"));
    await waitFor(() =>
      expect(document.querySelector('[data-task-history-dialog="true"]')).toBeNull(),
    );
    const dialog2 = await openTaskHistory(view);
    await waitFor(() => expect(showCalls).toBe(2));
    await waitFor(() => expect(dialog2.textContent).toContain("Second thread reason"));
    expect(dialog1.isConnected).toBe(false);

    resolveOld?.({ ...task1, state_history: historyWith("Stale first thread reason") });
    await Promise.resolve();
    await Promise.resolve();
    expect(dialog2.textContent).toContain("Second thread reason");
    expect(dialog2.textContent).not.toContain("Stale first thread reason");
    expect(showCalls).toBe(2);
    closeTaskHistory(dialog2);
    await waitFor(() =>
      expect(document.querySelector('[data-task-history-dialog="true"]')).toBeNull(),
    );

    flush(() => view.setThread("t1"));
    await waitFor(() =>
      expect(view.container.querySelector('[data-thread-task="task-1"]')).toBeTruthy(),
    );
    const dialog3 = await openTaskHistory(view);
    await waitFor(() => expect(showCalls).toBe(3));
    await waitFor(() => expect(dialog3.textContent).toContain("Fresh first thread reason"));
    expect(dialog3.textContent).not.toContain("Stale first thread reason");
  });

  it("shows the current blocked or failed reason in the history layer and deduplicates it by content", async () => {
    let current = taskOf({
      state: "failed",
      state_reason: "Preview link expired",
      state_history: [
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
          to: "failed" as const,
          source: "bot" as const,
          actor: "b1",
        },
      ],
    });
    const view = threadView({ tasks: [current], background: [] });
    view.command.mockImplementation(async (name: string) => {
      if (name === "background_process_list") return { sessions: [] };
      if (name === "conversation_read") return { messages: [root], has_more: false };
      if (name === "task_show") return current;
      throw new Error(`unexpected command ${name}`);
    });
    await waitFor(() =>
      expect(view.container.querySelector('[data-thread-task="task-1"]')).toBeTruthy(),
    );
    const dialog = await openTaskHistory(view);
    await waitFor(() =>
      expect(dialog.querySelector('[data-history-current="true"]')?.textContent).toBe(
        "Preview link expired",
      ),
    );
    expect(within(dialog).getAllByText("Preview link expired")).toHaveLength(1);

    current = {
      ...current,
      changed_seq: "2",
      state_history: [
        ...(current.state_history ?? []),
        {
          seq: "3",
          at: "2026-01-01T09:10:00.000Z",
          from: "in_progress" as const,
          to: "failed" as const,
          source: "bot" as const,
          actor: "b1",
          reason: "Preview link expired",
        },
      ],
    };
    flush(() => view.setTasks([current]));
    await waitFor(() => expect(dialog.querySelector('[data-history-current="true"]')).toBeNull());
    await waitFor(() =>
      expect(within(dialog).getAllByText("Preview link expired")).toHaveLength(1),
    );
  });

  it("hides composer and bubble Reply action when the Group is archived", async () => {
    const botReply: Message = {
      ...root,
      id: "r1",
      thread_id: "t1",
      author: { kind: "bot", id: "b1" },
      text: "Found it",
      seq: "r1",
      at: "2026-01-01T09:05:00.000Z",
    };
    const view = threadView({
      group: { ...group, archived: true },
      background: [],
      messages: [root, botReply],
    });
    await waitFor(() =>
      expect(view.container.querySelector('article[data-message="r1"]')).toBeTruthy(),
    );
    expect(view.container.querySelector("textarea")).toBeNull();
    expect(view.container.querySelector('[role="status"]')?.textContent).toContain("archived");
    expect(view.container.querySelector('button[aria-label*="Reply"]')).toBeNull();

    const botBubbleText = view.container.querySelector<HTMLElement>('article[data-message="r1"] p');
    if (!botBubbleText) throw new Error("no bot message text inside article");
    flush(() =>
      botBubbleText.dispatchEvent(
        new MouseEvent("contextmenu", {
          bubbles: true,
          cancelable: true,
          button: 2,
          clientX: 24,
          clientY: 36,
        }),
      ),
    );
    await waitFor(() => expect(document.querySelector('[data-message-menu="r1"]')).toBeTruthy());
    expect(document.querySelector('[data-message-menu-action="copy"]')).toBeTruthy();
    expect(document.querySelector('[data-message-menu-action="copyMarkdown"]')).toBeTruthy();
    expect(document.querySelector('[data-message-menu-action="reply"]')).toBeNull();
  });
});

describe("ThreadView coding conversations", () => {
  it("shows the Thread summary bar, More menu entry, exact reply anchor, and locates a requested Thread reply", async () => {
    const reply: Message = {
      ...root,
      id: "r1",
      thread_id: "t1",
      author: { kind: "user", id: "u1" },
      text: "Check the failing parser",
      seq: "r1",
      at: "2026-01-01T09:05:00.000Z",
    };
    const runningCoding: BackgroundProcessItem = {
      session_id: "s-thread-1",
      computer: "p1",
      bot: "b1",
      chat: "g1",
      thread: "t1",
      origin_message: "r1",
      status: "running",
      pty: true,
      can_inspect: true,
      can_stop: true,
      agent_tool: "dsh",
      agent_session_id: "as-t1",
      label: "Fix parser",
      started_at: "2026-01-01T09:05:10.000Z",
      conversation_available: true,
    };
    const [locateMessage, setLocateMessage] = createSignal<{
      thread: string;
      message: string;
      seq: number;
    } | null>(null);
    const view = threadView({
      background: [],
      messages: [root, reply],
      processes: [runningCoding],
      locateMessage,
    });
    await waitFor(() =>
      expect(view.getByRole("button", { name: /Coding chat.*Fix parser/ })).toBeTruthy(),
    );
    // Exact reply hit only: r1 has the button, t1 root does not.
    const r1Article = view.container.querySelector<HTMLElement>('article[data-message="r1"]');
    const t1Article = view.container.querySelector<HTMLElement>('article[data-message="t1"]');
    if (!r1Article || !t1Article) throw new Error("expected thread articles");
    expect(r1Article.querySelector('button[aria-label*="coding chat"]')).toBeTruthy();
    expect(t1Article.querySelector('button[aria-label*="coding chat"]')).toBeNull();

    // Thread More menu exposes Coding chat directory.
    const more = view.getByRole("button", { name: "More actions" });
    flush(() => fireEvent.click(more));
    const menuItem = await waitFor(() => {
      const found = document.querySelector<HTMLButtonElement>('[data-thread-action="coding"]');
      if (!found) throw new Error("expected [data-thread-action='coding']");
      return found;
    });
    flush(() => fireEvent.click(menuItem));
    const dialog = await waitFor(() => {
      const found = document.querySelector<HTMLElement>('[role="dialog"]');
      if (!found) throw new Error("expected directory dialog");
      return found;
    });
    const closeBtn = dialog.querySelector<HTMLButtonElement>('button[aria-label="Close"]');
    if (!closeBtn) throw new Error("expected directory close button");
    fireEvent.click(closeBtn);
    await waitFor(() => expect(document.querySelector('[role="dialog"]')).toBeNull());

    // locateMessage scrolls and focuses the targeted Thread reply.
    setLocateMessage({ thread: "t1", message: "r1", seq: 1 });
    await waitFor(() => expect(view.getByText("Back at the original message")).toBeTruthy());
    expect(document.activeElement).toBe(r1Article);
  });

  it("reacts to post-mount runThreadOf updates for wake Run activities and credentials and notes loaded Thread Runs", async () => {
    const noted: Message[] = [];
    const registry = createRunRegistry();
    const view = threadView({
      background: [],
      group: { ...group, active_runs: [] },
      onNoteThreads: (loaded) => noted.push(...loaded),
      runThreadOf: registry.threadOf,
      activities: [
        {
          run: "r-wake-live",
          bot: "b1",
          step: 1,
          actions: [],
          files: [],
          error: null,
          usage: null,
        },
      ],
      credentials: [
        {
          request: "v-wake",
          run: "r-wake-live",
          chat: "g1",
          bot: "b1",
          kind: "secret",
          name: "wake-token",
          label: "Wake token",
          purpose: "Finish background job.",
          saved: false,
          declined: false,
        },
      ],
    });
    await waitFor(() => expect(noted.some((message) => message.id === "t1")).toBe(true));
    expect(view.container.textContent).not.toContain("Wake token");
    // Late Run->Thread registration after mount must trigger reactive memo update.
    flush(() => registry.setThread("r-wake-live", "t1"));
    await waitFor(() => expect(view.container.textContent).toContain("Wake token"));
  });

  it("shows live activities stamped with this Thread's threadId even before a Message names the Run", async () => {
    const view = threadView({
      background: [],
      messages: [root],
      activities: [
        {
          run: "r-live-in-thread",
          bot: "b1",
          step: 4,
          threadId: "t1",
          actions: [
            {
              action: "a1",
              step: 4,
              tool: "shell",
              server: null,
              computer: null,
              status: "running",
              summary: "Inspecting thread logs",
              error: null,
              image: null,
            } as RunActivity["actions"][number],
          ],
          files: [],
          error: null,
          usage: null,
        },
        {
          run: "r-other-thread",
          bot: "b1",
          step: 9,
          threadId: "t-other",
          actions: [
            {
              action: "a2",
              step: 9,
              tool: "shell",
              server: null,
              computer: null,
              status: "running",
              summary: "Other thread work",
              error: null,
              image: null,
            } as RunActivity["actions"][number],
          ],
          files: [],
          error: null,
          usage: null,
        },
      ],
    });

    await waitFor(() => expect(view.container.textContent).toContain("Step 4"));
    expect(view.container.textContent).not.toContain("Step 9");
  });
});

describe("ThreadView phone layout", () => {
  const reply: Message = {
    ...root,
    id: "r-bot",
    thread_id: "t1",
    author: { kind: "bot", id: "b1" },
    acting: "u1",
    text: "Found the answer",
    seq: "r1",
    at: "2026-01-01T09:05:00.000Z",
  };

  function originBar(container: HTMLElement): HTMLElement {
    const found = container.querySelector<HTMLElement>("[data-thread-source]");
    if (!found) throw new Error("no phone Thread source block");
    return found;
  }

  function mobileIdentity(container: HTMLElement): HTMLButtonElement {
    const found = container.querySelector<HTMLButtonElement>("button[aria-label*=' · ']");
    if (!found) throw new Error("no mobile Thread identity");
    return found;
  }

  it("puts the full source at the content start and expands the original from the header name", async () => {
    const view = threadView({
      mobile: true,
      messages: [{ ...root, text: "Full root body" }, reply],
      tasks: [taskOf({ title: "Fix mobile header title" })],
      background: [],
    });
    const source = await waitFor(() => originBar(view.container));
    expect(source.parentElement?.classList.contains("chat__stream")).toBe(true);
    expect(source.dataset.expanded).toBe("false");
    expect(source.querySelector("[data-thread-source-title]")?.textContent).toContain(
      "Fix mobile header title",
    );
    expect(source.querySelector("[data-thread-group-name]")?.textContent).toBe("Team");
    const who = source.querySelector("[data-thread-source-who]");
    expect(who?.textContent).toMatch(/Ada·\d{1,2}:\d{2}/);
    expect(who?.querySelector("time")?.getAttribute("datetime")).toBe(root.at);
    expect(view.container.textContent).not.toMatch(/\d+ replies/);
    // The phone header is the three-capsule identity bar, and the root stays
    // out of the reply stream.
    const identity = mobileIdentity(view.container);
    expect(identity.getAttribute("aria-label")).toBe("Team · Fix mobile header title");
    expect(identity.getAttribute("aria-expanded")).toBe("false");
    expect(view.container.querySelector('article[data-message="t1"]')).toBeNull();
    flush(() => fireEvent.click(identity));
    await waitFor(() => expect(source.dataset.expanded).toBe("true"));
    expect(identity.getAttribute("aria-expanded")).toBe("true");
    expect(source.querySelector("[data-thread-root-extra]")?.textContent).toContain(
      "Full root body",
    );
  });

  it("localizes a failure preview in the phone origin bar and the desktop Thread title", async () => {
    flush(() => setLocale("zh-CN"));
    const failureRoot: Message = {
      ...root,
      text: "I could not answer: the Provider cut the reply at its output limit",
    };
    const phone = threadView({ mobile: true, messages: [failureRoot, reply], summaries: [] });
    const bar = await waitFor(() => originBar(phone.container));
    expect(bar.textContent).toContain(t("chat.failure.truncated"));
    expect(bar.textContent).not.toContain("Provider cut");
    expect(bar.textContent).not.toContain("I could not answer");
    phone.unmount();

    const failureSummary = summary("t1");
    failureSummary.thread.preview = "The Model returned an empty reply.";
    const desktop = threadView({ messages: [root, reply], summaries: [failureSummary] });
    await waitFor(() =>
      expect(desktop.container.querySelector("h2")?.textContent).toBe(
        t("chat.failure.empty_reply"),
      ),
    );
    expect(desktop.container.textContent).not.toContain("The Model returned an empty reply.");
    desktop.unmount();

    const fallback = threadView({ messages: [failureRoot, reply], summaries: [] });
    await waitFor(() =>
      expect(fallback.container.querySelector("h2")?.textContent).toContain(
        t("chat.failure.truncated"),
      ),
    );
    expect(fallback.container.querySelector("h2")?.textContent).not.toContain("Provider cut");
    fallback.unmount();

    const budgetRaw =
      "I stopped this run at its next safe point because it reached its wall-clock limit: 3731.533s elapsed (limit: 3600s).";
    const budgetFallback = threadView({
      messages: [{ ...root, text: budgetRaw }, reply],
      summaries: [],
    });
    await waitFor(() =>
      expect(budgetFallback.container.querySelector("h2")?.textContent).toContain("1 小时"),
    );
    expect(budgetFallback.container.querySelector("h2")?.textContent).not.toContain("wall-clock");
    expect(budgetFallback.container.querySelector("h2")?.textContent).not.toContain(
      "I could not answer",
    );
    budgetFallback.unmount();

    const quotaRaw =
      "I could not answer: your monthly Space Model spending limit is reached ($1.00 / $2.00, resets 2026-12-01); ask a Space Admin to adjust your limit or switch a private Bot to a Personal Model";
    const quotaFallback = threadView({
      messages: [{ ...root, text: quotaRaw }, reply],
      summaries: [],
      account: { ...account, role: "owner", is_admin: true },
    });
    await waitFor(() =>
      expect(quotaFallback.container.querySelector("h2")?.textContent).toContain("消费限额"),
    );
    expect(quotaFallback.container.querySelector("h2")?.textContent).not.toContain("Space Admin");
    quotaFallback.unmount();

    const quotaSummary = summary("t1");
    quotaSummary.thread.preview = quotaRaw;
    const owner = threadView({
      messages: [root, reply],
      summaries: [quotaSummary],
      account: { ...account, role: "owner", is_admin: true },
    });
    await waitFor(() =>
      expect(owner.container.querySelector("h2")?.textContent).toBe(
        t("chat.failure.quota.member_limit_admin"),
      ),
    );
    owner.unmount();
    const member = threadView({
      messages: [root, reply],
      summaries: [quotaSummary],
      account: { ...account, role: "member", is_admin: false },
    });
    await waitFor(() =>
      expect(member.container.querySelector("h2")?.textContent).toBe(
        t("chat.failure.quota.member_limit"),
      ),
    );
    member.unmount();

    const normal = threadView({ messages: [root, reply] });
    await waitFor(() =>
      expect(normal.container.querySelector("h2")?.textContent).toBe("Research this"),
    );
  });

  it("chips a verified Bot mention in the expanded source body", async () => {
    const mentionRoot: Message = { ...root, text: "Ask @Scout to verify", mentions: ["b1"] };
    const view = threadView({ mobile: true, messages: [mentionRoot, reply], background: [] });
    const source = await waitFor(() => originBar(view.container));
    flush(() => fireEvent.click(mobileIdentity(view.container)));
    await waitFor(() => expect(source.dataset.expanded).toBe("true"));
    expect(source.textContent).toContain("Ask @Scout to verify");
    const token = view.getByText("@Scout");
    expect(source.contains(token)).toBe(true);
  });

  it("shows the source block only for a phone Thread", async () => {
    const view = threadView({ messages: [root, reply] });
    await waitFor(() =>
      expect(view.container.querySelector('article[data-message="t1"]')).toBeTruthy(),
    );
    expect(view.container.querySelector("[data-thread-source]")).toBeNull();
  });

  it("always shows the phone overflow trigger with Copy link, even for an archived Thread", async () => {
    const view = threadView({ mobile: true, messages: [root, reply] });
    await waitFor(() =>
      expect(view.container.querySelector('article[data-message="r-bot"]')).toBeTruthy(),
    );
    const more = view.getByRole("button", { name: "More actions" });
    flush(() => fireEvent.click(more));
    await waitFor(() =>
      expect(document.querySelector('[data-thread-action="track-on-board"]')).toBeTruthy(),
    );
    view.unmount();
    document.querySelector("[role='menu']")?.remove();

    const archived = threadView({
      mobile: true,
      group: { ...group, archived: true },
      messages: [root, reply],
    });
    await waitFor(() =>
      expect(archived.container.querySelector('article[data-message="r-bot"]')).toBeTruthy(),
    );
    await openThreadMenu(archived);
    expect(document.querySelector('[data-thread-action="copy-link"]')).toBeTruthy();
  });

  it("shows no empty Chat placeholder when the phone origin bar and QuestionDock own the stream", async () => {
    const questionMessage: Message = {
      ...root,
      id: "r-question",
      thread_id: "t1",
      author: { kind: "bot", id: "b1" },
      text: "Pick a time",
      card: { kind: "question", question: "q1" },
      seq: "r1",
    };
    const question: QuestionView = {
      question: "q1",
      answer: null,
      message: "r-question",
      run: "r1",
      chat: "g1",
      bot: "b1",
      acting: "u1",
      step: 1,
      index: 0,
      call: "ask",
      input: { text: "Pick a time", options: ["8:30", "20:00"] },
      decision: null,
      expired: false,
      expires_at: null,
      closed: false,
      seq: "2",
    };
    const view = threadView({
      mobile: true,
      messages: [root, questionMessage],
      questions: { q1: question },
    });
    await waitFor(() => expect(view.getByRole("region", { name: "Pick a time" })).toBeTruthy());
    expect(view.queryByText(/This is the start of Team/)).toBeNull();
    const input = view.getByRole<HTMLTextAreaElement>("combobox", {
      name: t("group.threads.replyPlaceholder"),
    });
    const form = input.closest("form");
    expect(form).not.toBeNull();
    expect(form?.closest("[inert]")).toBeNull();
    expect(input.closest("[inert]")).toBeNull();
  });

  it("opens the bubble action sheet on a light tap and keeps the native long press", async () => {
    const view = threadView({ mobile: true, messages: [root, reply] });
    const article = await waitFor(() =>
      element<HTMLElement>(view.container, 'article[data-message="r-bot"]'),
    );
    const bubble = element<HTMLElement>(article, "[tabindex='-1']");
    const context = new MouseEvent("contextmenu", {
      bubbles: true,
      cancelable: true,
      button: 2,
      clientX: 24,
      clientY: 36,
    });
    flush(() => bubble.dispatchEvent(context));
    expect(context.defaultPrevented).toBe(false);
    expect(document.querySelector("[data-message-menu]")).toBeNull();

    flush(() => fireEvent.click(bubble));
    const sheet = await waitFor(() => {
      const found = document.querySelector<HTMLElement>('[data-message-menu="r-bot"]');
      if (!found) throw new Error("no bubble action sheet");
      return found;
    });
    expect(sheet.className).toContain("message-sheet");
    expect(
      [...sheet.querySelectorAll<HTMLButtonElement>("[data-message-menu-action]")].map((item) =>
        item.textContent?.trim(),
      ),
    ).toContain("Copy message");
  });

  it("shows the reader's own reply time below the bubble and the reply placeholder", async () => {
    const ownReply: Message = {
      ...reply,
      id: "r-own",
      author: { kind: "user", id: "u1" },
      acting: "u1",
      text: "My follow-up",
      seq: "r2",
      at: "2026-01-01T09:07:00.000Z",
    };
    const view = threadView({ mobile: true, messages: [root, reply, ownReply] });
    const article = await waitFor(() =>
      element<HTMLElement>(view.container, 'article[data-message="r-own"]'),
    );
    const time = element<HTMLTimeElement>(article, "time");
    expect(time.textContent).toMatch(/\d{1,2}:\d{2}/);
    expect(time.getAttribute("datetime")).toBe(ownReply.at);
    expect(view.getByRole("combobox").getAttribute("placeholder")).toBe("Reply…");
  });

  it("opens the lightbox for index 0 and index 1 images in the mobile source block and restores focus on close", async () => {
    const img1 = fileOf({
      id: "f-img-1",
      chat: "g1",
      name: "first.png",
      media_type: "image/png",
      size: 1200,
    });
    const img2 = fileOf({
      id: "f-img-2",
      chat: "g1",
      name: "second.png",
      media_type: "image/png",
      size: 1400,
    });

    // Single-image origin bar (index 0 must open!).
    const singleRoot: Message = { ...root, file: img1.id, files: [img1.id] };
    const single = threadView({
      mobile: true,
      messages: [singleRoot, reply],
      files: { [img1.id]: img1 },
    });
    const singleBar = await waitFor(() => originBar(single.container));
    flush(() => fireEvent.click(mobileIdentity(single.container)));
    const firstTrigger = await waitFor(() =>
      within(singleBar).getByRole("button", { name: /first\.png/ }),
    );
    flush(() => fireEvent.click(firstTrigger));
    const dialog = await waitFor(() => {
      const found = document.querySelector<HTMLElement>('[role="dialog"]');
      if (!found) throw new Error("no FileLightbox dialog for index 0");
      return found;
    });
    expect(dialog.textContent).toContain("first.png");
    flush(() => fireEvent.click(within(dialog).getByRole("button", { name: "Close image" })));
    await waitFor(() => expect(document.querySelector('[role="dialog"]')).toBeNull());
    expect(document.activeElement).toBe(firstTrigger);
    single.unmount();

    // Two-image origin bar opens index 0 and index 1 and restores focus to the clicked button.
    const pairRoot: Message = { ...root, file: img1.id, files: [img1.id, img2.id] };
    const pair = threadView({
      mobile: true,
      messages: [pairRoot, reply],
      files: { [img1.id]: img1, [img2.id]: img2 },
    });
    const pairBar = await waitFor(() => originBar(pair.container));
    flush(() => fireEvent.click(mobileIdentity(pair.container)));
    const firstBtn = await waitFor(() =>
      within(pairBar).getByRole("button", { name: /first\.png/ }),
    );
    const secondBtn = within(pairBar).getByRole("button", { name: /second\.png/ });
    flush(() => fireEvent.click(firstBtn));
    const pairDialog0 = await waitFor(() => {
      const found = document.querySelector<HTMLElement>('[role="dialog"]');
      if (!found) throw new Error("no FileLightbox dialog for pair index 0");
      return found;
    });
    expect(pairDialog0.textContent).toContain("first.png");
    flush(() => fireEvent.click(within(pairDialog0).getByRole("button", { name: "Close image" })));
    await waitFor(() => expect(document.querySelector('[role="dialog"]')).toBeNull());
    expect(document.activeElement).toBe(firstBtn);

    flush(() => fireEvent.click(secondBtn));
    const pairDialog1 = await waitFor(() => {
      const found = document.querySelector<HTMLElement>('[role="dialog"]');
      if (!found) throw new Error("no FileLightbox dialog for pair index 1");
      return found;
    });
    expect(pairDialog1.textContent).toContain("second.png");
    flush(() => fireEvent.click(within(pairDialog1).getByRole("button", { name: "Close image" })));
    await waitFor(() => expect(document.querySelector('[role="dialog"]')).toBeNull());
    expect(document.activeElement).toBe(secondBtn);
  });

  it("keeps non-image and mixed-attachment roots in the reply stream on mobile while collapsing raster-image-only roots", async () => {
    const img = fileOf({
      id: "f-img",
      chat: "g1",
      name: "photo.png",
      media_type: "image/png",
      size: 1000,
    });
    const pdf = fileOf({
      id: "f-pdf",
      chat: "g1",
      name: "brief.pdf",
      media_type: "application/pdf",
      size: 2048,
    });

    // PDF-only root stays in the stream with its attachment rendered.
    const pdfView = threadView({
      mobile: true,
      messages: [{ ...root, file: pdf.id, files: [pdf.id] }, reply],
      files: { [pdf.id]: pdf },
    });
    await waitFor(() =>
      expect(pdfView.container.querySelector('article[data-message="t1"]')).toBeTruthy(),
    );
    expect(pdfView.container.querySelector("[data-thread-source]")).toBeTruthy();
    expect(pdfView.container.textContent).toContain("brief.pdf");
    pdfView.unmount();

    // Mixed image + PDF root also stays in the stream so the PDF is never lost.
    const mixedView = threadView({
      mobile: true,
      messages: [{ ...root, file: img.id, files: [img.id, pdf.id] }, reply],
      files: { [img.id]: img, [pdf.id]: pdf },
    });
    await waitFor(() =>
      expect(mixedView.container.querySelector('article[data-message="t1"]')).toBeTruthy(),
    );
    expect(mixedView.container.querySelector("[data-thread-source]")).toBeTruthy();
    expect(mixedView.container.textContent).toContain("brief.pdf");
    mixedView.unmount();

    // A root whose file has not loaded stays in the stream rather than hiding
    // behind an origin bar that could not show it.
    const unloadedView = threadView({
      mobile: true,
      messages: [{ ...root, file: "f-unloaded", files: ["f-unloaded"] }, reply],
      files: {},
    });
    await waitFor(() =>
      expect(unloadedView.container.querySelector('article[data-message="t1"]')).toBeTruthy(),
    );
    expect(unloadedView.container.querySelector("[data-thread-source]")).toBeTruthy();
    expect(unloadedView.container.querySelector("[data-thread-root-toggle]")).toBeNull();
    unloadedView.unmount();

    // Raster-image-only root still collapses into the origin bar.
    const imageView = threadView({
      mobile: true,
      messages: [{ ...root, file: img.id, files: [img.id] }, reply],
      files: { [img.id]: img },
    });
    await waitFor(() => expect(originBar(imageView.container)).toBeTruthy());
    expect(imageView.container.querySelector('article[data-message="t1"]')).toBeNull();
  });

  it("uses stacked pane chrome for compact desktop without activating phone-only DOM", async () => {
    const view = threadView({
      compact: true,
      mobile: false,
      messages: [root, reply],
    });
    await waitFor(() =>
      expect(view.container.querySelector('article[data-message="t1"]')).toBeTruthy(),
    );

    // Compact stacked pane controls: Back button + Track in overflow menu, no expand/close.
    expect(view.getByRole("button", { name: /Back/i })).toBeTruthy();
    expect(view.queryByRole("button", { name: /Expand/i })).toBeNull();
    expect(view.queryByRole("button", { name: /Close thread/i })).toBeNull();
    expect(view.queryByRole("button", { name: "Track on Board" })).toBeNull();
    const more = view.getByRole("button", { name: "More actions" });
    flush(() => fireEvent.click(more));
    await waitFor(() =>
      expect(document.querySelector('[data-thread-action="track-on-board"]')).toBeTruthy(),
    );
    flush(() => fireEvent.click(more));

    // Desktop-only Thread DOM stays intact: <h2> title, root in stream,
    // no .thread-root origin bar, desktop reply placeholder, and right-click context menu.
    // Idle Threads stay quiet instead of printing an affirmative "Idle" badge.
    expect(view.getByRole("heading", { level: 2, name: "Research this" })).toBeTruthy();
    expect(view.queryByText("Team")).toBeNull();
    expect(view.queryByText("Idle")).toBeNull();
    expect(view.queryByRole("region", { name: "Threads" })).toBeNull();
    expect(view.getByRole("combobox").getAttribute("placeholder")).not.toBe("Reply…");

    const botArticle = element<HTMLElement>(view.container, 'article[data-message="r-bot"]');
    const botBubble = element<HTMLElement>(botArticle, '[tabindex="-1"]');
    // Click does NOT open a phone tap sheet; right-click opens desktop context menu.
    flush(() => fireEvent.click(botBubble));
    expect(document.querySelector('[data-message-menu="r-bot"]')).toBeNull();
    const ctx = new MouseEvent("contextmenu", {
      bubbles: true,
      cancelable: true,
      button: 2,
      clientX: 30,
      clientY: 40,
    });
    flush(() => botBubble.dispatchEvent(ctx));
    expect(ctx.defaultPrevented).toBe(true);
    const menu = await waitFor(() => {
      const found = document.querySelector<HTMLElement>('[data-message-menu="r-bot"]');
      if (!found) throw new Error("no desktop context menu in compact Thread");
      return found;
    });
    expect(menu.classList.contains("message-sheet")).toBe(false);
  });

  it("shows the user's question in the mobile source body instead of raw screen-context markup", async () => {
    const screenRoot: Message = {
      ...root,
      text: [
        "[Screen context: Chrome — CI Run #42 — Failure summary]",
        "URL: https://ci.example.test/runs/42",
        "Error: ECONNREFUSED",
        "",
        "Why did CI fail?",
      ].join("\n"),
    };
    const view = threadView({ mobile: true, messages: [screenRoot, reply], background: [] });
    const source = await waitFor(() => originBar(view.container));
    flush(() => fireEvent.click(mobileIdentity(view.container)));
    await waitFor(() => expect(source.dataset.expanded).toBe("true"));
    expect(source.querySelector("[data-thread-root-extra]")?.textContent).toContain(
      "Why did CI fail?",
    );
    expect(source.textContent).not.toContain("[Screen context:");
    view.unmount();

    const contextOnlyRoot: Message = {
      ...root,
      text: ["[Screen context: Preview — Exam #12]", "Formula snippet"].join("\n"),
    };
    const contextOnly = threadView({
      mobile: true,
      messages: [contextOnlyRoot, reply],
      background: [],
    });
    const contextSource = await waitFor(() => originBar(contextOnly.container));
    flush(() => fireEvent.click(mobileIdentity(contextOnly.container)));
    await waitFor(() => expect(contextSource.dataset.expanded).toBe("true"));
    expect(contextSource.querySelector("[data-thread-root-extra]")?.textContent).toContain(
      "Preview — Exam #12",
    );
    expect(contextSource.textContent).not.toContain("[Screen context:");
  });

  it("shows Working when only a coding session is active, while draft Tasks keep Draft and Start", async () => {
    const runningCoding: BackgroundProcessItem = {
      session_id: "s-coding-1",
      computer: "c1",
      bot: bot.id,
      chat: group.id,
      thread: "t1",
      origin_message: "t1",
      status: "running",
      pty: true,
      can_inspect: true,
      can_stop: true,
      agent_tool: "agy",
      agent_session_id: "sess-1",
      label: "Product design",
      started_at: "2026-04-06T00:00:01Z",
      conversation_available: true,
    };
    const unbound = threadView({
      background: [],
      messages: [root, reply],
      processes: [runningCoding],
    });
    await waitFor(() =>
      expect(unbound.container.querySelector("[data-thread-status]")?.textContent).toBe("Working"),
    );
    expect(unbound.container.querySelector("[data-thread-task]")).toBeNull();
    cleanup();

    const codingOnly = threadView({
      background: [],
      messages: [root, reply],
      tasks: [taskOf({ state: "in_progress", active_run: null })],
      processes: [runningCoding],
    });
    const status = await waitFor(() => {
      const found = codingOnly.container.querySelector<HTMLElement>('[data-thread-task="task-1"]');
      if (!found || !found.textContent?.includes("Working")) {
        throw new Error("no coding-only Working status");
      }
      return found;
    });
    expect(status.textContent).toContain("Working");
    expect(status.querySelector("use[href='/sprite.svg#i-play']")).toBeTruthy();
    expect(codingOnly.container.querySelector("[data-kind]")).toBeNull();
    await openThreadMenu(codingOnly);
    expect(taskMenuActionIds()).toEqual([
      "copy-link",
      "complete",
      "edit",
      "history",
      "coding",
      "cancel",
    ]);
    expect(document.querySelector('[data-task-menu-action="stop"]')).toBeNull();
    flush(() => fireEvent.click(taskMenuItem("complete")));
    await waitFor(() =>
      expect(codingOnly.command).toHaveBeenCalledWith("task_complete", { task: "task-1" }),
    );
    expect(document.querySelector('[role="alertdialog"]')).toBeNull();
    cleanup();

    const draft = threadView({
      background: [],
      messages: [root, reply],
      tasks: [taskOf({ state: "draft" })],
      processes: [runningCoding],
    });
    const row = await waitFor(() => {
      const found = draft.container.querySelector<HTMLElement>("[data-kind]");
      if (!found) throw new Error("no draft notice row");
      return found;
    });
    expect(row.querySelector("[data-task-status]")?.textContent).toContain("Draft");
    expect(draft.queryByText("Working")).toBeNull();
    const start = within(row).getByRole("button", { name: "Start" });
    expect(start.className).toContain("btn--primary");
    expect(draft.container.querySelector("[data-thread-status]")).toBeNull();
  });

  it("shows the full Task title in the header and source, and reveals the original from the header name", async () => {
    const task: TaskView = {
      task: "task-mobile-title",
      group: group.id,
      root_message: "t1",
      thread: "t1",
      title: "Fix mobile header title",
      owner: account.id,
      assignee: bot.id,
      tags: [],
      needs: [],
      state: "in_progress",
      active_run: null,
      claimed_by: null,
      created: "2026-04-06T00:00:00Z",
      changed_seq: "2",
    };
    const chattyRoot: Message = {
      ...root,
      text: "Hey @Scout can you look at this screenshot?",
      mentions: [bot.id],
    };
    const view = threadView({
      mobile: true,
      background: [],
      messages: [chattyRoot, reply],
      tasks: [task],
    });
    const source = await waitFor(() => originBar(view.container));
    expect(within(source).getByText("Fix mobile header title")).toBeTruthy();
    expect(within(source).queryByText(/look at this screenshot/)).toBeNull();
    const identity = mobileIdentity(view.container);
    expect(identity.getAttribute("aria-label")).toBe("Team · Fix mobile header title");
    expect(identity.textContent).toContain("Fix mobile header title");
    flush(() => fireEvent.click(identity));
    await waitFor(() => expect(within(source).getByText(/look at this screenshot/)).toBeTruthy());
    expect(within(source).getByText("@Scout")).toBeTruthy();
    view.unmount();

    // A root carrying a Card is not collapsible: the source still names the
    // real title at the content start and the root Card stays in the stream.
    const cardRoot: Message = {
      ...root,
      text: "Card root body",
      card: { kind: "question", question: "q-card-root" },
    };
    const nonCollapsible = threadView({
      mobile: true,
      background: [],
      messages: [cardRoot, reply],
      tasks: [task],
    });
    const nonSource = await waitFor(() => originBar(nonCollapsible.container));
    expect(
      within(nonSource).getByRole("heading", { level: 2, name: "Fix mobile header title" }),
    ).toBeTruthy();
    await waitFor(() =>
      expect(nonCollapsible.container.querySelector('article[data-message="t1"]')).toBeTruthy(),
    );
    expect(mobileIdentity(nonCollapsible.container).getAttribute("aria-expanded")).toBeNull();
    expect(nonCollapsible.container.querySelector("[data-thread-root-extra]")).toBeNull();
  });

  it("renders no empty origin extra when the root text already equals the title", async () => {
    const untitled = threadView({
      mobile: true,
      background: [],
      messages: [{ ...root, text: "Plain root body" }, reply],
    });
    const untitledSource = await waitFor(() => originBar(untitled.container));
    flush(() => fireEvent.click(mobileIdentity(untitled.container)));
    await waitFor(() => expect(untitledSource.dataset.expanded).toBe("true"));
    expect(untitledSource.querySelector("[data-thread-root-extra]")?.textContent).toContain(
      "Plain root body",
    );
    cleanup();

    const sameTitle = threadView({
      mobile: true,
      background: [],
      messages: [{ ...root, text: "Same body" }, reply],
      tasks: [taskOf({ title: "Same body" })],
    });
    const sameTitleSource = await waitFor(() => originBar(sameTitle.container));
    flush(() => fireEvent.click(mobileIdentity(sameTitle.container)));
    await waitFor(() => expect(sameTitleSource.dataset.expanded).toBe("true"));
    expect(sameTitle.container.querySelector("[data-thread-root-extra]")).toBeNull();
  });

  it("fuses normal phone Task status into the origin meta and renders one fallback or notice row without a root", async () => {
    const normal = threadView({
      mobile: true,
      messages: [root],
      tasks: [taskOf({ state: "in_progress" })],
      background: [],
      summaries: [
        { ...summary("t1", []), next_wake_at: "2099-01-01T00:00:00.000Z" },
        summary("t2", []),
      ],
    });
    const normalBar = await waitFor(() => originBar(normal.container));
    const meta = element<HTMLElement>(normalBar, "[data-thread-source-meta]");
    expect(meta.querySelector("[data-task-status]")?.textContent).toContain("In progress");
    expect(meta.querySelector("[data-thread-source-who]")?.textContent).toMatch(
      /Ada·\d{1,2}:\d{2}/,
    );
    expect(normal.container.querySelector("[data-kind]")).toBeNull();
    expect(
      meta.querySelectorAll("button, a[href], input, select, textarea, [tabindex]"),
    ).toHaveLength(0);
    cleanup();

    const blocked = threadView({
      mobile: true,
      messages: [root],
      tasks: [taskOf({ state: "blocked", state_reason: "Waiting on owner" })],
      background: [],
    });
    const blockedBar = await waitFor(() => originBar(blocked.container));
    expect(blockedBar.querySelector("[data-task-status]")).toBeNull();
    expect(blockedBar.querySelector("[data-thread-source-who]")?.textContent).toMatch(
      /Ada·\d{1,2}:\d{2}/,
    );
    const notice = element<HTMLElement>(blocked.container, "[data-kind]");
    expect(notice.dataset.kind).toBe("notice");
    expect(notice.textContent).toContain("Needs attention");
    expect(notice.textContent).toContain("Waiting on owner");
    expect(blocked.container.querySelectorAll("[data-kind]")).toHaveLength(1);
    cleanup();

    const cardRoot: Message = {
      ...root,
      card: { kind: "question", question: "q-card-root" },
    };
    const fallback = threadView({
      mobile: true,
      messages: [cardRoot],
      tasks: [taskOf({ state: "in_progress", active_run: "run-active" })],
      background: [],
    });
    const fallbackRow = await waitFor(() => {
      const found = fallback.container.querySelector<HTMLElement>("[data-kind]");
      if (!found) throw new Error("no fallback row");
      return found;
    });
    expect(fallbackRow.dataset.kind).toBe("fallback");
    expect(fallbackRow.querySelectorAll("button")).toHaveLength(0);
    expect(fallback.container.querySelector("[data-thread-source]")).toBeTruthy();
    await waitFor(() =>
      expect(fallback.container.querySelector('article[data-message="t1"]')).toBeTruthy(),
    );
    cleanup();

    const cardFailed = threadView({
      mobile: true,
      messages: [cardRoot],
      tasks: [taskOf({ state: "failed", state_reason: "Preview link expired" })],
      background: [],
    });
    const failedRow = await waitFor(() => {
      const found = cardFailed.container.querySelector<HTMLElement>("[data-kind]");
      if (!found) throw new Error("no failed notice row");
      return found;
    });
    expect(failedRow.dataset.kind).toBe("notice");
    expect(cardFailed.container.querySelectorAll("[data-kind]")).toHaveLength(1);
    expect(within(failedRow).getByRole("button", { name: "Retry" })).toBeTruthy();
    await waitFor(() =>
      expect(cardFailed.container.querySelector('article[data-message="t1"]')).toBeTruthy(),
    );
  });

  it("keeps the phone source block in the scrollable stream and expands it from the header", async () => {
    const view = threadView({
      mobile: true,
      messages: [{ ...root, text: "Full root body" }, reply],
      tasks: [taskOf({ state: "in_progress", title: "Align rollout" })],
      background: [],
    });
    const source = await waitFor(() => originBar(view.container));
    expect(source.parentElement?.classList.contains("chat__stream")).toBe(true);
    expect(source.querySelector("[data-thread-source-title]")?.textContent).toContain(
      "Align rollout",
    );
    flush(() => fireEvent.click(mobileIdentity(view.container)));
    await waitFor(() => expect(source.dataset.expanded).toBe("true"));
    expect(source.querySelector("[data-thread-root-extra]")?.textContent).toContain(
      "Full root body",
    );
    expect(view.container.querySelectorAll("textarea")).toHaveLength(1);
    // The header is the three-capsule identity bar, not an in-flow origin bar.
    expect(view.container.querySelector("[class~='thread-view__head--mobile']")).toBeTruthy();
    expect(view.container.querySelector("[data-thread-root-toggle]")).toBeNull();
  });

  it("drops the stream-leading origin when the root stops being collapsible", async () => {
    const viewport = {
      height: 400,
      offsetTop: 0,
      offsetLeft: 0,
      width: 390,
      addEventListener: () => {},
      removeEventListener: () => {},
    };
    Object.defineProperty(window, "visualViewport", { configurable: true, value: viewport });
    let liveRoot: Message = { ...root, text: "Full root body" };
    const view = threadView({
      mobile: true,
      background: [],
      tasks: [taskOf({ title: "Align rollout" })],
      onRead: async () => ({ messages: [liveRoot, reply], has_more: false }),
    });
    const bar = await waitFor(() => originBar(view.container));
    flush(() => fireEvent.click(mobileIdentity(view.container)));
    await waitFor(() => expect(bar.dataset.expanded).toBe("true"));
    expect(bar.querySelector("[data-thread-root-extra]")?.textContent).toContain("Full root body");

    liveRoot = { ...liveRoot, card: { kind: "question", question: "q-late" } };
    flush(() => view.setGroupMessageVersion((version) => version + 1));
    await waitFor(() =>
      expect(view.container.querySelector('article[data-message="t1"]')).toBeTruthy(),
    );
    await waitFor(() =>
      expect(view.container.querySelector("[data-thread-root-extra]")).toBeNull(),
    );
    expect(view.container.querySelector("[data-thread-source]")).toBeTruthy();
  });

  it("compensates the stream scroll for header changes and follows the foot", async () => {
    const observers: Array<{ target: Element; callback: ResizeObserverCallback }> = [];
    class FakeResizeObserver {
      constructor(private callback: ResizeObserverCallback) {}
      observe(target: Element) {
        observers.push({ target, callback: this.callback });
      }
      unobserve() {}
      disconnect() {}
    }
    vi.stubGlobal("ResizeObserver", FakeResizeObserver);
    try {
      const view = threadView({ tasks: [taskOf()], messages: [root], background: [] });
      await waitFor(() =>
        expect(view.container.querySelector('[data-thread-task="task-1"]')).toBeTruthy(),
      );
      const stream = element<HTMLElement>(view.container, ".chat__stream");
      const observer = observers.find((entry) => entry.target === stream);
      if (!observer) throw new Error("stream ResizeObserver not attached");
      let clientHeight = 500;
      const scrollHeight = 2000;
      let scrollTop = 300;
      Object.defineProperty(stream, "clientHeight", {
        configurable: true,
        get: () => clientHeight,
      });
      Object.defineProperty(stream, "scrollHeight", {
        configurable: true,
        get: () => scrollHeight,
      });
      Object.defineProperty(stream, "scrollTop", {
        configurable: true,
        get: () => scrollTop,
        set: (value: number) => {
          scrollTop = value;
        },
      });
      flush(() => stream.dispatchEvent(new Event("scroll")));
      clientHeight = 456;
      flush(() => observer.callback([], observer as unknown as ResizeObserver));
      expect(scrollTop).toBe(344);

      clientHeight = 500;
      scrollTop = 1500;
      flush(() => stream.dispatchEvent(new Event("scroll")));
      clientHeight = 456;
      flush(() => observer.callback([], observer as unknown as ResizeObserver));
      expect(scrollTop).toBe(1544);
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it("lets the stream ResizeObserver alone compensate CodingSummaryBar visibility", async () => {
    const observers: Array<{ target: Element; callback: ResizeObserverCallback }> = [];
    class FakeResizeObserver {
      constructor(private callback: ResizeObserverCallback) {}
      observe(target: Element) {
        observers.push({ target, callback: this.callback });
      }
      unobserve() {}
      disconnect() {}
    }
    vi.stubGlobal("ResizeObserver", FakeResizeObserver);
    const originalOffsetHeight = Object.getOwnPropertyDescriptor(
      HTMLElement.prototype,
      "offsetHeight",
    );
    Object.defineProperty(HTMLElement.prototype, "offsetHeight", {
      configurable: true,
      get(this: HTMLElement) {
        return this.classList.contains("chat__coding-bar") ? 44 : 0;
      },
    });
    try {
      const processes: CommandResultMap["background_process_list"]["sessions"] = [];
      const view = threadView({
        tasks: [taskOf()],
        messages: [root],
        background: [],
        processes,
      });
      await waitFor(() =>
        expect(view.container.querySelector('[data-thread-task="task-1"]')).toBeTruthy(),
      );
      await Promise.resolve();
      await Promise.resolve();
      const stream = element<HTMLElement>(view.container, "[data-chat-stream]");
      const observer = observers.find((entry) => entry.target === stream);
      if (!observer) throw new Error("stream ResizeObserver not attached");
      let clientHeight = 500;
      const scrollHeight = 2000;
      let scrollTop = 300;
      Object.defineProperty(stream, "clientHeight", {
        configurable: true,
        get: () => clientHeight,
      });
      Object.defineProperty(stream, "scrollHeight", {
        configurable: true,
        get: () => scrollHeight,
      });
      Object.defineProperty(stream, "scrollTop", {
        configurable: true,
        get: () => scrollTop,
        set: (value: number) => {
          scrollTop = value;
        },
      });
      flush(() => stream.dispatchEvent(new Event("scroll")));
      expect(view.queryByRole("button", { name: /Coding chat/ })).toBeNull();

      // Showing the bar shrinks the stream; nothing moves before the observer runs.
      processes.push({
        session_id: "s-coding-scroll",
        computer: "p1",
        bot: bot.id,
        chat: group.id,
        thread: "t1",
        origin_message: "t1",
        status: "running",
        pty: true,
        can_inspect: true,
        can_stop: true,
        agent_tool: "dsh",
        agent_session_id: "as-scroll",
        label: "Fix parser",
        started_at: "2026-01-01T09:05:10.000Z",
        conversation_available: true,
      });
      view.commands.onBackgroundProcessesChanged?.("");
      await waitFor(
        () => expect(view.queryByRole("button", { name: /Coding chat/ })).toBeTruthy(),
        { timeout: 2000 },
      );
      expect(scrollTop).toBe(300);
      clientHeight = 456;
      flush(() => observer.callback([], observer as unknown as ResizeObserver));
      expect(scrollTop).toBe(344);

      // Hiding the bar grows the stream back; only the observer compensates.
      processes.length = 0;
      view.commands.onBackgroundProcessesChanged?.("");
      await waitFor(() => expect(view.queryByRole("button", { name: /Coding chat/ })).toBeNull(), {
        timeout: 2000,
      });
      expect(scrollTop).toBe(344);
      clientHeight = 500;
      flush(() => observer.callback([], observer as unknown as ResizeObserver));
      expect(scrollTop).toBe(300);
    } finally {
      if (originalOffsetHeight) {
        Object.defineProperty(HTMLElement.prototype, "offsetHeight", originalOffsetHeight);
      } else {
        Reflect.deleteProperty(HTMLElement.prototype, "offsetHeight");
      }
      vi.unstubAllGlobals();
    }
  });
});

describe("ThreadView detail task menu", () => {
  function runningCoding(): BackgroundProcessItem {
    return {
      session_id: "s-coding-1",
      computer: "c1",
      bot: bot.id,
      chat: group.id,
      thread: "t1",
      origin_message: "t1",
      status: "running",
      pty: true,
      can_inspect: true,
      can_stop: true,
      agent_tool: "agy",
      agent_session_id: "sess-1",
      label: "Product design",
      started_at: "2026-04-06T00:00:01Z",
      conversation_available: true,
    };
  }

  it("opens the mobile More sheet with the shared order, separators, and Draft Start", async () => {
    const onTaskChanged = vi.fn();
    const view = threadView({
      mobile: true,
      tasks: [taskOf({ state: "draft", tags: ["design"] })],
      messages: [root],
      background: [],
      onTaskChanged,
    });
    await waitFor(() =>
      expect(view.container.querySelector('[data-thread-task="task-1"]')).toBeTruthy(),
    );
    const trigger = view.getByRole("button", { name: "More actions" });
    expect(trigger.getAttribute("aria-haspopup")).toBe("menu");
    expect(trigger.getAttribute("aria-expanded")).toBe("false");
    expect(trigger.getAttribute("aria-controls")).toBeNull();
    const menu = await openThreadMenu(view);
    expect(trigger.getAttribute("aria-expanded")).toBe("true");
    expect(trigger.getAttribute("aria-controls")).toBe(menu.id);
    expect(menu.classList.contains("thread-task-menu")).toBe(true);
    expect(menu.classList.contains("popover--sheet")).toBe(true);
    expect(taskMenuActionIds()).toEqual([
      "copy-link",
      "complete",
      "set-ready",
      "edit",
      "history",
      "cancel",
    ]);
    expect(taskMenuSeparatorCount()).toBe(2);
    expect(document.querySelector('[data-task-menu-action="set-draft"]')).toBeNull();
    expect(menu.textContent).not.toContain("Move to Draft");
    const items = [...menu.querySelectorAll<HTMLButtonElement>('[role="menuitem"]')];
    await waitFor(() => expect(document.activeElement).toBe(items[0]));
    flush(() => fireEvent.click(taskMenuItem("set-ready")));
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeNull());
    await waitFor(() =>
      expect(view.command).toHaveBeenCalledWith("task_set_state", {
        task: "task-1",
        state: "ready",
      }),
    );
    expect(onTaskChanged).toHaveBeenCalled();
  });

  it("offers exactly one Archive action on a phone bound Task", async () => {
    const view = threadView({
      mobile: true,
      tasks: [taskOf({ state: "completed" })],
      messages: [root],
      background: [],
    });
    await waitFor(() =>
      expect(view.container.querySelector('[data-thread-task="task-1"]')).toBeTruthy(),
    );
    await openThreadMenu(view);
    const archiveLabels = [...document.querySelectorAll('[role="menuitem"]')].filter(
      (item) => item.textContent?.trim() === "Archive",
    );
    expect(archiveLabels).toHaveLength(1);
    expect(document.querySelectorAll('[data-task-menu-action="archive"]')).toHaveLength(1);
    expect(document.querySelector('[data-thread-action="archive"]')).toBeNull();
  });

  it("keeps More on read-only and archived Tasks with history and optional coding only", async () => {
    const reader = {
      id: "u2",
      display_name: "Rae",
      is_admin: false,
      role: "member",
    } as Account;
    const readGroup: Group = {
      ...group,
      members: [
        { member: { kind: "user", id: "u1" }, role: "manage" },
        { member: { kind: "user", id: "u2" }, role: "read" },
        { member: { kind: "bot", id: "b1" }, role: "post" },
      ],
    };
    const task = taskOf({ state: "in_progress" });
    const readOnly = threadView({
      account: reader,
      group: readGroup,
      tasks: [task],
      messages: [root],
      background: [],
    });
    readOnly.command.mockImplementation(async (name: string) => {
      if (name === "background_process_list") return { sessions: [] };
      if (name === "conversation_read") return { messages: [root], has_more: false };
      if (name === "task_show") return { ...task, state_history: [] };
      throw new Error(`unexpected command ${name}`);
    });
    await waitFor(() =>
      expect(readOnly.container.querySelector('[data-thread-task="task-1"]')).toBeTruthy(),
    );
    expect(readOnly.container.querySelector("textarea")).toBeNull();
    await openThreadMenu(readOnly);
    expect(taskMenuActionIds()).toEqual(["copy-link", "history"]);
    expect(taskMenuSeparatorCount()).toBe(1);
    expect(document.querySelector('[data-task-menu-action="complete"]')).toBeNull();
    flush(() => fireEvent.click(taskMenuItem("history")));
    await waitFor(() =>
      expect(document.querySelector('[data-task-history-dialog="true"]')).toBeTruthy(),
    );
    cleanup();

    const codingReadOnly = threadView({
      account: reader,
      group: readGroup,
      tasks: [task],
      messages: [root],
      background: [],
      processes: [runningCoding()],
    });
    await waitFor(() =>
      expect(codingReadOnly.container.querySelector('[data-thread-task="task-1"]')).toBeTruthy(),
    );
    await openThreadMenu(codingReadOnly);
    expect(taskMenuActionIds()).toEqual(["copy-link", "history", "coding"]);
    expect(taskMenuSeparatorCount()).toBe(1);
    expect(document.querySelector('[data-task-menu-action="stop"]')).toBeNull();
    expect(document.querySelector('[data-thread-action="coding"]')).toBeTruthy();
    cleanup();

    const archived = threadView({
      group: { ...group, archived: true },
      tasks: [taskOf({ state: "completed" })],
      messages: [root],
      background: [],
    });
    await waitFor(() =>
      expect(archived.container.querySelector('[data-thread-task="task-1"]')).toBeTruthy(),
    );
    expect(archived.container.querySelector("textarea")).toBeNull();
    expect(archived.container.querySelector('[role="status"]')?.textContent).toContain("archived");
    await openThreadMenu(archived);
    expect(taskMenuActionIds()).toEqual(["copy-link", "history"]);
    expect(taskMenuSeparatorCount()).toBe(1);
  });

  it("confirms Cancel always, keeps its error in the dialog, and refuses duplicate submits", async () => {
    const onTaskChanged = vi.fn();
    let cancelCalls = 0;
    let rejectFirst: ((reason: unknown) => void) | undefined;
    let resolveSecond: ((value: unknown) => void) | undefined;
    const view = threadView({ tasks: [taskOf()], background: [], onTaskChanged });
    view.command.mockImplementation(async (name: string) => {
      if (name === "background_process_list") return { sessions: [] };
      if (name === "conversation_read") return { messages: [root], has_more: false };
      if (name === "task_cancel") {
        cancelCalls += 1;
        if (cancelCalls === 1) {
          return await new Promise((_, reject) => {
            rejectFirst = reject;
          });
        }
        return await new Promise((resolve) => {
          resolveSecond = resolve;
        });
      }
      throw new Error(`unexpected command ${name}`);
    });
    await waitFor(() =>
      expect(view.container.querySelector('[data-thread-task="task-1"]')).toBeTruthy(),
    );
    await openThreadMenu(view);
    flush(() => fireEvent.click(taskMenuItem("cancel")));
    let dialog = await waitFor(() => {
      const found = document.querySelector<HTMLElement>('[role="alertdialog"]');
      if (!found) throw new Error("no cancel confirmation");
      return found;
    });
    expect(dialog.textContent).toContain("Cancel Task");
    expect(dialog.textContent).toContain("This can't be undone");
    expect(document.activeElement).toBe(dialogFooterButton(dialog, "Cancel"));
    const confirm = within(dialog).getByRole("button", { name: "Cancel Task" });
    expect(confirm.className).toContain("btn--danger");
    expect(cancelCalls).toBe(0);
    flush(() => expect(closeShortcutLayer()).toBe(true));
    await waitFor(() => expect(document.querySelector('[role="alertdialog"]')).toBeNull());
    expect(cancelCalls).toBe(0);

    await openThreadMenu(view);
    flush(() => fireEvent.click(taskMenuItem("cancel")));
    dialog = await waitFor(() => {
      const found = document.querySelector<HTMLElement>('[role="alertdialog"]');
      if (!found) throw new Error("no cancel confirmation");
      return found;
    });
    flush(() => fireEvent.click(dialogFooterButton(dialog, "Cancel Task")));
    await waitFor(() => expect(cancelCalls).toBe(1));
    flush(() => fireEvent.click(dialogFooterButton(dialog, "Cancel Task")));
    expect(cancelCalls).toBe(1);
    rejectFirst?.(new ProtocolError("unavailable", "cancel failed"));
    await waitFor(() => {
      const alert = within(dialog).queryByRole("alert");
      if (!alert) throw new Error("no cancel error");
      expect(alert.textContent).not.toBe("");
    });
    expect(dialogFooterButton(dialog, "Cancel Task").hasAttribute("disabled")).toBe(false);
    flush(() => fireEvent.click(dialogFooterButton(dialog, "Cancel Task")));
    await waitFor(() => expect(cancelCalls).toBe(2));
    resolveSecond?.({ task: "task-1", state: "canceled" });
    await waitFor(() => expect(document.querySelector('[role="alertdialog"]')).toBeNull());
    expect(onTaskChanged).toHaveBeenCalledTimes(1);
  });

  it("refuses a duplicate complete confirmation while the first write is pending", async () => {
    let completeCalls = 0;
    let resolveComplete: ((value: unknown) => void) | undefined;
    const view = threadView({
      tasks: [taskOf({ state: "claimed", active_run: "run-1", claimed_by: "b1" })],
      background: [],
    });
    view.command.mockImplementation(async (name: string) => {
      if (name === "background_process_list") return { sessions: [] };
      if (name === "conversation_read") return { messages: [root], has_more: false };
      if (name === "task_complete") {
        completeCalls += 1;
        return await new Promise((resolve) => {
          resolveComplete = resolve;
        });
      }
      throw new Error(`unexpected command ${name}`);
    });
    await waitFor(() =>
      expect(view.container.querySelector('[data-thread-task="task-1"]')).toBeTruthy(),
    );
    await openThreadMenu(view);
    flush(() => fireEvent.click(taskMenuItem("complete")));
    const dialog = await waitFor(() => {
      const found = document.querySelector<HTMLElement>('[role="alertdialog"]');
      if (!found) throw new Error("no complete confirmation");
      return found;
    });
    const confirm = within(dialog).getByRole("button", { name: "Mark complete" });
    flush(() => fireEvent.click(confirm));
    await waitFor(() => expect(completeCalls).toBe(1));
    flush(() => fireEvent.click(confirm));
    expect(completeCalls).toBe(1);
    resolveComplete?.({ task: "task-1", state: "completed" });
    await waitFor(() => expect(document.querySelector('[role="alertdialog"]')).toBeNull());
  });

  it("starts a Draft through planPlainGroupReady and refreshes partial success", async () => {
    const twoBotGroup: Group = {
      ...group,
      members: [
        { member: { kind: "user", id: "u1" }, role: "manage" },
        { member: { kind: "bot", id: "b1" }, role: "post" },
        { member: { kind: "bot", id: "b2" }, role: "post" },
      ],
    };
    const onEditTask = vi.fn();
    const multi = threadView({
      group: twoBotGroup,
      bots: [bot, { ...bot, id: "b2", name: "Quill" } as Bot],
      tasks: [taskOf({ state: "draft", assignee: null })],
      messages: [root],
      background: [],
      onEditTask,
    });
    const multiRow = await waitFor(() => {
      const found = multi.container.querySelector<HTMLElement>("[data-kind]");
      if (!found) throw new Error("no draft notice row");
      return found;
    });
    flush(() => fireEvent.click(within(multiRow).getByRole("button", { name: "Start" })));
    expect(onEditTask).toHaveBeenCalledWith(expect.objectContaining({ task: "task-1" }), {
      thenSetReady: true,
    });
    expect(multi.command).not.toHaveBeenCalledWith("task_update", expect.anything());
    expect(multi.command).not.toHaveBeenCalledWith("task_set_state", expect.anything());
    cleanup();

    const soleBotGroup: Group = {
      ...group,
      members: [
        { member: { kind: "user", id: "u1" }, role: "manage" },
        { member: { kind: "bot", id: "b1" }, role: "post" },
      ],
    };
    const onTaskChanged = vi.fn();
    let rejectState: ((reason: unknown) => void) | undefined;
    const sole = threadView({
      group: soleBotGroup,
      tasks: [taskOf({ state: "draft", assignee: null })],
      messages: [root],
      background: [],
      onTaskChanged,
    });
    sole.command.mockImplementation(async (name: string, args?: Record<string, unknown>) => {
      if (name === "background_process_list") return { sessions: [] };
      if (name === "conversation_read") return { messages: [root], has_more: false };
      if (name === "task_update") return { task: args?.task };
      if (name === "task_set_state") {
        return await new Promise((_, reject) => {
          rejectState = reject;
        });
      }
      throw new Error(`unexpected command ${name}`);
    });
    const soleRow = await waitFor(() => {
      const found = sole.container.querySelector<HTMLElement>("[data-kind]");
      if (!found) throw new Error("no draft notice row");
      return found;
    });
    flush(() => fireEvent.click(within(soleRow).getByRole("button", { name: "Start" })));
    await waitFor(() =>
      expect(sole.command).toHaveBeenCalledWith("task_update", {
        task: "task-1",
        assignee: "b1",
      }),
    );
    await waitFor(() =>
      expect(sole.command).toHaveBeenCalledWith("task_set_state", {
        task: "task-1",
        state: "ready",
      }),
    );
    rejectState?.(new ProtocolError("unavailable", "ready failed"));
    await waitFor(() => expect(onTaskChanged).toHaveBeenCalled());
    await waitFor(() => {
      const alert = sole.container.querySelector('[role="alert"]');
      if (!alert) throw new Error("no start failure alert");
      expect(alert.textContent).not.toBe("");
    });
    cleanup();

    const noBotGroup: Group = {
      ...group,
      members: [{ member: { kind: "user", id: "u1" }, role: "manage" }],
    };
    const noBot = threadView({
      group: noBotGroup,
      bots: [],
      tasks: [taskOf({ state: "draft", assignee: null })],
      messages: [root],
      background: [],
    });
    const noBotRow = await waitFor(() => {
      const found = noBot.container.querySelector<HTMLElement>("[data-kind]");
      if (!found) throw new Error("no draft notice row");
      return found;
    });
    flush(() => fireEvent.click(within(noBotRow).getByRole("button", { name: "Start" })));
    expect(noBot.command).not.toHaveBeenCalledWith("task_update", expect.anything());
    expect(noBot.command).not.toHaveBeenCalledWith("task_set_state", expect.anything());
    await waitFor(() =>
      expect(noBot.container.querySelector('[role="alert"]')?.textContent).toContain("Bot"),
    );
  });

  it("starts a paused Task from its notice by setting it Ready", async () => {
    const onTaskChanged = vi.fn();
    const view = threadView({
      tasks: [taskOf({ state: "paused" })],
      messages: [root],
      background: [],
      onTaskChanged,
    });
    const row = await waitFor(() => {
      const found = view.container.querySelector<HTMLElement>("[data-kind]");
      if (!found) throw new Error("no paused notice row");
      return found;
    });
    expect(row.textContent).toContain("Paused");
    const start = within(row).getByRole("button", { name: "Start" });
    flush(() => fireEvent.click(start));
    await waitFor(() =>
      expect(view.command).toHaveBeenCalledWith("task_set_state", {
        task: "task-1",
        state: "ready",
      }),
    );
    expect(view.command).not.toHaveBeenCalledWith("task_update", expect.anything());
    expect(onTaskChanged).toHaveBeenCalled();
  });

  it("navigates the task menu from the keyboard, yields Tab from the trigger, and does not steal focus outside", async () => {
    const view = threadView({
      tasks: [taskOf({ state: "claimed", active_run: "run-1", claimed_by: "b1" })],
      background: [],
    });
    await waitFor(() =>
      expect(view.container.querySelector('[data-thread-task="task-1"]')).toBeTruthy(),
    );
    const trigger = view.getByRole("button", { name: "More actions" });
    expect(trigger.getAttribute("aria-haspopup")).toBe("menu");
    expect(trigger.getAttribute("aria-expanded")).toBe("false");
    expect(trigger.getAttribute("aria-controls")).toBeNull();
    const menu = await openThreadMenu(view);
    expect(trigger.getAttribute("aria-expanded")).toBe("true");
    expect(trigger.getAttribute("aria-controls")).toBe(menu.id);
    expect(menu.classList.contains("thread-task-menu")).toBe(true);
    expect(taskMenuActionIds()).toEqual([
      "copy-link",
      "complete",
      "stop",
      "edit",
      "history",
      "cancel",
    ]);
    expect(taskMenuSeparatorCount()).toBe(2);
    const items = [...menu.querySelectorAll<HTMLButtonElement>('[role="menuitem"]')];
    await waitFor(() => expect(document.activeElement).toBe(items[0]));
    flush(() => fireEvent.keyDown(items[0]!, { key: "ArrowDown" }));
    expect(document.activeElement).toBe(items[1]);
    flush(() => fireEvent.keyDown(items[1]!, { key: "End" }));
    expect(document.activeElement).toBe(items.at(-1));
    flush(() => fireEvent.keyDown(items.at(-1)!, { key: "Home" }));
    expect(document.activeElement).toBe(items[0]);
    flush(() => fireEvent.keyDown(items[0]!, { key: "ArrowUp" }));
    expect(document.activeElement).toBe(items.at(-1));
    flush(() => expect(closeShortcutLayer()).toBe(true));
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeNull());
    expect(document.activeElement).toBe(trigger);

    flush(() => fireEvent.click(trigger));
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeTruthy());
    await waitFor(() =>
      expect(document.activeElement).toBe(document.querySelector("[role='menuitem']")),
    );
    flush(() => fireEvent.keyDown(document.activeElement!, { key: "Tab" }));
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeNull());
    await waitFor(() =>
      expect(document.activeElement).toBe(view.getByRole("button", { name: "Close Thread" })),
    );

    flush(() => fireEvent.click(trigger));
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeTruthy());
    await waitFor(() =>
      expect(document.activeElement).toBe(document.querySelector("[role='menuitem']")),
    );
    flush(() => fireEvent.keyDown(document.activeElement!, { key: "Tab", shiftKey: true }));
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeNull());
    await waitFor(() =>
      expect(document.activeElement).toBe(view.getByRole("button", { name: "Expand Thread" })),
    );

    flush(() => fireEvent.click(trigger));
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeTruthy());
    flush(() =>
      fireEvent.pointerDown(view.getByRole("heading", { level: 2, name: "Align rollout" })),
    );
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeNull());
    expect(document.activeElement).not.toBe(trigger);
  });

  it("overlays live Task state on an embedded task_detail Card and shrinks it in place", async () => {
    const detailTask = "0190a5b0-0000-7000-8000-000000000001";
    const detailGroup = "0190a5b0-0000-7000-8000-000000000002";
    const detailThread = "0190a5b0-0000-7000-8000-000000000003";
    const detailMessage = {
      ...root,
      id: "m-detail",
      seq: "t2",
      thread_id: "t1",
      reply_to: "t1",
      author: { kind: "bot", id: "b1" },
      text: "",
      card: {
        kind: "task_detail",
        input: {
          task: detailTask,
          group: detailGroup,
          thread: detailThread,
          state: "in_progress",
          completed: [{ text: "Wrote the migration" }, { text: "Updated the page" }],
          next_steps: [
            { owner: "user", text: "Approve the release" },
            { owner: "bot", text: "Watch CI" },
          ],
        },
      },
    } as unknown as Message;
    const bound = taskOf({
      task: detailTask,
      group: detailGroup,
      thread: "t1",
      root_message: "t1",
    });
    const view = threadView({
      tasks: [{ ...bound, state: "blocked" }],
      messages: [root, detailMessage],
      background: [],
    });
    const card = () => view.container.querySelector('[data-message="m-detail"]') as HTMLElement;
    await waitFor(() => expect(card()).toBeTruthy());
    await waitFor(() =>
      expect(within(card()).getByRole("heading", { level: 2 }).textContent).toBe("Needs you"),
    );
    expect(card().textContent).toContain("Approve the release");
    expect(card().textContent).not.toContain("Watch CI");
    expect(card().textContent).toContain("Wrote the migration");

    flush(() => view.setTasks([{ ...bound, state: "completed" }]));
    await waitFor(() =>
      expect(within(card()).getByRole("heading", { level: 2 }).textContent).toContain("Completed"),
    );
    expect(card().textContent).not.toContain("Approve the release");
    expect(card().textContent).not.toContain("Next steps");
    expect(within(card()).getAllByRole("heading", { level: 2 })).toHaveLength(1);
    expect(card().textContent).toContain("Wrote the migration");
  });

  it("renders a completed Task state as a flat quiet check instead of a green badge", async () => {
    const view = threadView({
      tasks: [taskOf({ state: "completed" })],
      messages: [root],
    });
    const state = await waitFor(() => {
      const found = view.container.querySelector<HTMLElement>('[data-task-status="completed"]');
      if (!found) throw new Error("no completed task state");
      return found;
    });
    expect(state.className).not.toContain("badge");
    expect(state.className).toContain("thread-task-status--quiet");
    expect(state.querySelector('[href="/sprite.svg#i-check"]')).toBeTruthy();
    expect(state.textContent).toContain("Completed");
  });

  it("evicts a cached Thread when its read rejects with 403/404 after switching away", async () => {
    const cache = createThreadCache();
    cache.saveThread("g1", "t1", {
      messages: [root],
      hasEarlierMessages: false,
      olderCursor: null,
    });
    let rejectT1!: (reason: unknown) => void;
    const view = threadView({
      threadCache: cache,
      onRead: (args) => {
        if (args?.thread === "t1") {
          return new Promise((_, reject) => {
            rejectT1 = reject;
          });
        }
        return Promise.resolve({
          messages: [{ ...root, id: "t2", thread_id: "t2", text: "Other thread" }],
          has_more: false,
        });
      },
    });
    await waitFor(() => expect(rejectT1).toBeTypeOf("function"));

    // Switch to t2 before t1's read settles with access loss.
    flush(() => view.setThread("t2"));
    await waitFor(() => expect(view.container.textContent).toContain("Other thread"));

    rejectT1(new ProtocolError("forbidden", "no access"));
    await waitFor(() => expect(cache.getThread("g1", "t1")).toBeUndefined());
    expect(view.container.textContent).toContain("Other thread");
  });

  it("trusts authoritative GroupRunSummary.can_stop for Stop and mobile read-only cues", async () => {
    // can_stop: true offers Stop even when no user Message carries the Run id
    // (such as a Board claim or wake Run) and avoids the other-member mobile cue.
    const stoppableGroup: Group = {
      ...group,
      active_runs: [
        {
          run: "board-claim-1",
          bot: "b1",
          thread_id: "t1",
          status: "running",
          can_stop: true,
        },
      ],
    };
    const stoppable = threadView({
      mobile: true,
      group: stoppableGroup,
      messages: [root],
      background: [],
      summaries: [summary("t1", []), summary("t2", [])],
      onRefreshThreads: async () => [summary("t1", []), summary("t2", [])],
    });
    const stopButton = await waitFor(() =>
      within(stoppable.container).getByRole<HTMLButtonElement>("button", {
        name: "Stop your work in this thread",
      }),
    );
    expect(stoppable.container.querySelectorAll('[data-jobline="work"]')).toHaveLength(1);
    flush(() => fireEvent.click(stopButton));
    await waitFor(() =>
      expect(stoppable.command).toHaveBeenCalledWith("run_stop", { run: "board-claim-1" }),
    );

    // can_stop: false omits Stop even when the viewer's Message names the Run,
    // and keeps the read-only mobile cue.
    const readOnlyGroup: Group = {
      ...group,
      active_runs: [
        {
          run: "locked-1",
          bot: "b1",
          thread_id: "t1",
          status: "running",
          can_stop: false,
        },
      ],
    };
    const readOnly = threadView({
      mobile: true,
      group: readOnlyGroup,
      messages: [{ ...root, run: "locked-1", runs: ["locked-1"] }],
      background: [],
      summaries: [summary("t1", []), summary("t2", [])],
    });
    const row = await waitFor(() => {
      const found = readOnly.container.querySelector<HTMLElement>('[data-jobline="work"]');
      if (!found) throw new Error("no read-only mobile work line");
      return found;
    });
    expect(row.textContent).toContain("Working…");
    expect(
      within(readOnly.container).queryByRole("button", { name: "Stop your work in this thread" }),
    ).toBeNull();
  });

  it("suppresses working status, Stop, and mobile other-member cue while connectionUncertain, while keeping failed", async () => {
    const workingGroup: Group = {
      ...group,
      active_runs: [
        {
          run: "own-run",
          bot: "b1",
          thread_id: "t1",
          status: "running",
          can_stop: true,
        },
        {
          run: "other-run",
          bot: "b1",
          thread_id: "t1",
          status: "running",
          can_stop: false,
        },
      ],
    };
    const workingSummary: ThreadSummary = {
      ...summary("t1", [
        { subagent: "s1", title: "Research", status: "running", run: "sub1", can_stop: true },
      ]),
      status: "working",
    };

    const uncertainDesktop = threadView({
      connectionUncertain: true,
      group: workingGroup,
      messages: [root],
      summaries: [workingSummary],
      processes: [
        {
          session: "ps-1",
          chat: "g1",
          thread: "t1",
          run: "own-run",
          bot: "b1",
          command: "codex exec",
          status: "running",
          started_at: "2026-01-01T09:00:00.000Z",
          ended_at: null,
          exit_code: null,
          kind: "coding",
          coding: { tool: "codex", session: "c-1", title: "Fix" },
        } as unknown as BackgroundProcessItem,
      ],
    });
    await waitFor(() => expect(uncertainDesktop.container.textContent).toContain("Research this"));
    expect(within(uncertainDesktop.container).queryByText("Working…")).toBeNull();
    expect(
      within(uncertainDesktop.container).queryByRole("button", {
        name: "Stop your work in this thread",
      }),
    ).toBeNull();
    cleanup();

    const uncertainMobile = threadView({
      mobile: true,
      connectionUncertain: true,
      group: workingGroup,
      messages: [root],
      background: [],
      summaries: [{ ...summary("t1", []), status: "working" }],
    });
    await waitFor(() => expect(uncertainMobile.container.textContent).toContain("Team"));
    expect(uncertainMobile.container.querySelector('[data-jobline="work"]')).toBeNull();
    cleanup();

    const failedSummary: ThreadSummary = {
      ...summary("t1", []),
      status: "failed",
    };
    const uncertainFailed = threadView({
      connectionUncertain: true,
      group,
      messages: [root],
      background: [],
      summaries: [failedSummary],
    });
    await waitFor(() => expect(within(uncertainFailed.container).getByText("Failed")).toBeTruthy());
    cleanup();

    const boundInProgress: TaskView = {
      task: "tk-1",
      group: "g1",
      root_message: "t1",
      thread: "t1",
      title: "Ship it",
      owner: "u1",
      assignee: "b1",
      tags: [],
      needs: [],
      state: "in_progress",
      active_run: "own-run",
      claimed_by: "b1",
      created: "2026-01-01T09:00:00.000Z",
      changed_seq: "1",
    };
    const uncertainTask = threadView({
      connectionUncertain: true,
      group: workingGroup,
      messages: [root],
      background: [],
      summaries: [{ ...summary("t1", []), status: "working" }],
      tasks: [boundInProgress],
    });
    await waitFor(() =>
      expect(within(uncertainTask.container).getByText("In progress")).toBeTruthy(),
    );
    expect(within(uncertainTask.container).queryByText("Working")).toBeNull();
    expect(within(uncertainTask.container).queryByText("Working…")).toBeNull();
  });

  it("converges silently and refreshes threads when Thread Stop catches runAlreadySettled", async () => {
    const onRefreshThreads = vi.fn(async () => [summary("t1", [])]);
    const stoppableGroup: Group = {
      ...group,
      active_runs: [
        {
          run: "finished-1",
          bot: "b1",
          thread_id: "t1",
          status: "running",
          can_stop: true,
        },
      ],
    };
    const view = threadView({
      group: stoppableGroup,
      messages: [root],
      background: [],
      summaries: [{ ...summary("t1", []), status: "working" }],
      onRefreshThreads,
      onRunStop: async () => {
        throw new ProtocolError("invalid_argument", "the run already finished; nothing to stop");
      },
    });
    const stopButton = await waitFor(() =>
      within(view.container).getByRole<HTMLButtonElement>("button", {
        name: "Stop your work in this thread",
      }),
    );
    flush(() => fireEvent.click(stopButton));
    await waitFor(() => expect(onRefreshThreads).toHaveBeenCalledTimes(1));
    expect(within(view.container).queryByRole("alert")).toBeNull();
  });
});

describe("ThreadView queued Run at the bottom", () => {
  const activeWork = {
    bot: "b1",
    executing_main: 3,
    max_concurrent_runs_per_bot: 3,
    queued_main: 4,
    waiting_main: 1,
    opaque_busy_count: 0,
    runs: [],
  };
  it("names the queued Bot and capacity and opens the shared worklist", async () => {
    const queuedGroup: Group = {
      ...group,
      status: "working",
      active_runs: [{ run: "rq", bot: "b1", thread_id: "t1", status: "queued" }],
    };
    const onOpenActiveWork = vi.fn();
    const view = threadView({ group: queuedGroup, activeWork, onOpenActiveWork });
    const row = await waitFor(() => view.getByRole("button", { name: "Scout · Queued 3/3" }));
    expect(view.queryByRole("button", { name: "Cancel queued" })).toBeNull();
    flush(() => fireEvent.click(row));
    expect(onOpenActiveWork).toHaveBeenCalledWith(expect.any(HTMLElement), "b1");
  });

  it("still names the Bot from the Group projection when run_show is refused", async () => {
    const queuedGroup: Group = {
      ...group,
      status: "working",
      active_runs: [{ run: "rq", bot: "b1", thread_id: "t1", status: "queued" }],
    };
    const onOpenActiveWork = vi.fn();
    const view = threadView({
      group: queuedGroup,
      activeWork,
      onOpenActiveWork,
      runShow: () => Promise.reject(new Error("no such run")),
    });
    const row = await waitFor(() => view.getByRole("button", { name: "Scout · Queued 3/3" }));
    expect(view.queryByRole("button", { name: "Cancel queued" })).toBeNull();
    flush(() => fireEvent.click(row));
    expect(onOpenActiveWork).toHaveBeenCalledWith(expect.any(HTMLElement), "b1");
  });

  it("shows the queue row as offline while the connection is uncertain", async () => {
    const queuedGroup: Group = {
      ...group,
      status: "working",
      active_runs: [{ run: "rq", bot: "b1", thread_id: "t1", status: "queued" }],
    };
    const onOpenActiveWork = vi.fn();
    const view = threadView({
      group: queuedGroup,
      activeWork,
      connectionUncertain: true,
      onOpenActiveWork,
    });
    const row = await waitFor(() => view.getByRole("button", { name: "Offline" }));
    expect(view.queryByRole("button", { name: "Cancel queued" })).toBeNull();
    flush(() => fireEvent.click(row));
    expect(onOpenActiveWork).toHaveBeenCalledWith(expect.any(HTMLElement), "b1");
  });

  it("prefers the viewer's own queued Run over another member's earlier one", async () => {
    const beta = { id: "b2", owner: "u1", name: "Beta" } as unknown as Bot;
    const queuedGroup: Group = {
      ...group,
      status: "working",
      active_runs: [
        { run: "r-other", bot: "b1", thread_id: "t1", status: "queued", can_stop: true },
        { run: "r-own", bot: "b2", thread_id: "t1", status: "queued", can_stop: false },
      ],
    };
    const onOpenActiveWork = vi.fn();
    const runShow = vi.fn(async () => {
      throw new Error("no such run");
    });
    const view = threadView({
      group: queuedGroup,
      bots: [bot, beta],
      messages: [{ ...root, run: "r-own", runs: ["r-own"] }],
      activeWork,
      onOpenActiveWork,
      runShow,
    });
    const row = await waitFor(() => view.getByRole("button", { name: "Beta · Queued 3/3" }));
    expect(runShow).toHaveBeenLastCalledWith({ run: "r-own" });
    flush(() => fireEvent.click(row));
    expect(onOpenActiveWork).toHaveBeenCalledWith(expect.any(HTMLElement), "b2");
  });

  it("falls back to a stoppable queued Run when none belongs to the viewer", async () => {
    const beta = { id: "b2", owner: "u1", name: "Beta" } as unknown as Bot;
    const queuedGroup: Group = {
      ...group,
      status: "working",
      active_runs: [
        { run: "r-other", bot: "b1", thread_id: "t1", status: "queued", can_stop: false },
        { run: "r-stoppable", bot: "b2", thread_id: "t1", status: "queued", can_stop: true },
      ],
    };
    const onOpenActiveWork = vi.fn();
    const runShow = vi.fn(async () => {
      throw new Error("no such run");
    });
    const view = threadView({
      group: queuedGroup,
      bots: [bot, beta],
      activeWork,
      onOpenActiveWork,
      runShow,
    });
    const row = await waitFor(() => view.getByRole("button", { name: "Beta · Queued 3/3" }));
    expect(runShow).toHaveBeenCalledWith({ run: "r-stoppable" });
    flush(() => fireEvent.click(row));
    expect(onOpenActiveWork).toHaveBeenCalledWith(expect.any(HTMLElement), "b2");
  });
});
describe("ThreadView A5 phone chrome", () => {
  it("moves the ordinary working Stop into the phone composer and keeps Stop and Send independent", async () => {
    stubMatchMedia({ width: 390 });
    const active: Group = {
      ...group,
      status: "working",
      active_runs: [
        { run: "main-1", bot: "b1", thread_id: "t1", status: "running", can_stop: true },
      ],
    };
    const workingSummary = { ...summary("t1", []), status: "working" as const };
    const view = threadView({
      mobile: true,
      group: active,
      messages: [{ ...root, run: "main-1", runs: ["main-1"] }],
      background: [],
      summaries: [workingSummary, summary("t2", [])],
    });
    const field = await waitFor(() => view.getByRole("combobox"));
    const form = field.closest("form");
    if (!form) throw new Error("missing Thread composer form");
    expect(form.matches('[class~="composer--a5"]')).toBe(true);
    const stop = await waitFor(() =>
      within(form).getByRole<HTMLButtonElement>("button", {
        name: "Stop your work in this thread",
      }),
    );
    expect(stop.getAttribute("aria-label")).toBe("Stop your work in this thread");
    expect(view.container.querySelector("[data-chat-live]")).toBeNull();
    expect(view.container.querySelector("[data-jobline]")).toBeNull();
    expect(view.getByRole("button", { name: "Back to Group" })).toBeTruthy();
    const identity = view.getByRole("button", { name: "Team · Research this" });
    expect(identity.getAttribute("aria-expanded")).toBe("false");

    flush(() => fireEvent.input(field, { target: { value: "Follow up" } }));
    const send = await waitFor(() =>
      within(form).getByRole<HTMLButtonElement>("button", { name: "Send Message" }),
    );
    expect(send).not.toBe(stop);
    expect(form.matches('[class~="composer--split"]')).toBe(true);
    expect(stop.isConnected).toBe(true);

    flush(() => fireEvent.click(stop));
    await waitFor(() => expect(view.command).toHaveBeenCalledWith("run_stop", { run: "main-1" }));
  });

  it("offers the dock jump arrow on a phone Thread but keeps the root source and draft intact", async () => {
    stubMatchMedia({ width: 390 });
    const reply: Message = {
      ...root,
      id: "r-bot",
      thread_id: "t1",
      author: { kind: "bot", id: "b1" },
      acting: "u1",
      text: "Found the answer",
      seq: "r1",
      at: "2026-01-01T09:05:00.000Z",
    };
    const view = threadView({
      mobile: true,
      messages: [root, reply],
      background: [],
    });
    const stream = await waitFor(() => {
      const found = view.container.querySelector<HTMLElement>("[data-chat-stream]");
      if (!found) throw new Error("missing Thread stream");
      return found;
    });
    const layout = {
      scrollTop: 0,
      scrollHeight: 1000,
      clientHeight: 400,
      tops: { t1: 0, "r-bot": 200 },
    };
    installStreamLayout(stream, layout);
    await waitFor(() => expect(layout.scrollTop).toBe(1000));
    expect(view.container.querySelector("[data-chat-return]")).toBeNull();

    layout.scrollTop = 300;
    fireEvent.scroll(stream);
    const arrow = await waitFor(() => {
      const found = view.container.querySelector<HTMLButtonElement>('[data-chat-return="latest"]');
      if (!found) throw new Error("no Thread jump arrow");
      return found;
    });
    expect(arrow.closest("[data-chat-dock]")).toBeTruthy();
    expect(arrow.closest("form")).toBeNull();
    expect(arrow.getAttribute("aria-label")).toBe("Back to latest");

    const field = view.getByRole<HTMLTextAreaElement>("combobox");
    flush(() => fireEvent.input(field, { target: { value: "Keep this reply" } }));
    flush(() => fireEvent.click(arrow));
    await waitFor(() => expect(layout.scrollTop).toBe(1000));
    await waitFor(() => expect(view.container.querySelector("[data-chat-return]")).toBeNull());
    expect(field.value).toBe("Keep this reply");
    expect(view.container.querySelector("[data-thread-source]")).toBeTruthy();
  });
});

describe("ThreadView Task Status refresh", () => {
  const GROUP_ID = "0190a5b0-0000-7000-8000-000000000111";
  const THREAD_ID = "0190a5b0-0000-7000-8000-000000000112";
  const taskEntry = (task: string, title: string) => ({
    kind: "task",
    task,
    group: GROUP_ID,
    thread: THREAD_ID,
    title,
    group_name: "Team",
    group_bot_count: 1,
    state: "in_progress",
    activity: "idle",
  });

  it("refreshes embedded task_ref and task_list cards when taskEvents advances", async () => {
    const taskA = "0190a5b0-0000-7000-8000-000000000101";
    const taskB = "0190a5b0-0000-7000-8000-000000000102";
    const refMessage = {
      ...root,
      id: "m-ref",
      seq: "t2",
      thread_id: "t1",
      reply_to: "t1",
      author: { kind: "bot", id: "b1" },
      text: "",
      card: {
        kind: "task_ref",
        input: {
          task: taskA,
          group: GROUP_ID,
          thread: THREAD_ID,
          title: "Ref snapshot",
          state: "ready",
        },
      },
      task_status: { hidden: false, items: [taskEntry(taskA, "Ref initial")] },
    } as unknown as Message;
    const listMessage = {
      ...root,
      id: "m-list",
      seq: "t3",
      thread_id: "t1",
      reply_to: "t1",
      author: { kind: "bot", id: "b1" },
      text: "",
      card: {
        kind: "task_list",
        input: {
          title: "Plan",
          items: [
            {
              kind: "task",
              task: taskB,
              group: GROUP_ID,
              thread: THREAD_ID,
              title: "B",
              state: "in_progress",
            },
          ],
          preserve_order: true,
        },
      },
      task_status: { hidden: false, items: [taskEntry(taskB, "List initial")] },
    } as unknown as Message;
    const view = threadView({
      messages: [root, refMessage, listMessage],
      taskEvents: 0,
      onTaskStatusRefresh: () => ({
        items: [taskEntry(taskA, "Ref updated"), taskEntry(taskB, "List updated")],
      }),
    });
    await waitFor(() => expect(view.getByText("Ref initial")).toBeTruthy());
    expect(view.getByText("List initial")).toBeTruthy();
    expect(view.command).not.toHaveBeenCalledWith("task_status_refresh", expect.anything());

    flush(() => view.setTaskEvents(1));
    await waitFor(() => expect(view.getByText("Ref updated")).toBeTruthy());
    expect(view.getByText("List updated")).toBeTruthy();
    expect(view.command).toHaveBeenCalledWith("task_status_refresh", {
      tasks: expect.arrayContaining([taskA, taskB]),
    });
  });
});

describe("ThreadView work progress", () => {
  const entries = [
    { title: "Read request", state: "done" as const },
    { title: "Research", state: "done" as const },
    { title: "Write report", state: "doing" as const },
    { title: "Send report", state: "pending" as const },
  ];

  it("shows the dock bar for a working bound Task and opens the panel without clear", async () => {
    const store = createWorkPlanStore();
    store.seedPlan("g1", "t1", { entries, updated_at: "2026-01-01T10:00:00.000Z" });
    flush();
    const view = threadView({
      workPlans: store,
      messages: [{ ...root, run: "r1" }],
      tasks: [taskOf({ state: "in_progress", active_run: "r1" })],
      summaries: [{ ...summary("t1", []), status: "working" }, summary("t2", [])],
    });
    const dock = await waitFor(() =>
      element<HTMLButtonElement>(view.container, "[data-work-progress-dock]"),
    );
    expect(dock.textContent).toContain("2/4");
    expect(dock.textContent).toContain("Working on: Write report");
    expect(view.queryByRole("button", { name: "Work progress · 2/4" })).toBeNull();

    flush(() => fireEvent.click(dock));
    const panel = await waitFor(() => {
      const found = document.querySelector<HTMLElement>("[data-work-progress-panel]");
      if (!found) throw new Error("no progress panel");
      return found;
    });
    expect(panel.getAttribute("aria-modal")).toBeNull();
    expect(panel.textContent).toContain("Write report");
    expect(within(panel).queryByRole("button", { name: "Clear progress" })).toBeNull();
    expect(within(panel).queryByRole("button", { name: /View run details/ })).toBeTruthy();
    closeShortcutLayer();
    flush();
    await waitFor(() => expect(document.querySelector("[data-work-progress-panel]")).toBeNull());
    view.unmount();
  });

  it("hides View run details when the viewer cannot read the bound Run", async () => {
    const store = createWorkPlanStore();
    store.seedPlan("g1", "t1", { entries, updated_at: "2026-01-01T10:00:00.000Z" });
    flush();
    const view = threadView({
      account: { ...account, id: "u2" },
      workPlans: store,
      tasks: [taskOf({ state: "in_progress", active_run: "r1" })],
      summaries: [{ ...summary("t1", []), status: "working" }, summary("t2", [])],
    });
    const dock = await waitFor(() =>
      element<HTMLButtonElement>(view.container, "[data-work-progress-dock]"),
    );
    flush(() => fireEvent.click(dock));
    const panel = await waitFor(() => {
      const found = document.querySelector<HTMLElement>("[data-work-progress-panel]");
      if (!found) throw new Error("no progress panel");
      return found;
    });
    expect(within(panel).queryByRole("button", { name: /View run details/ })).toBeNull();
    closeShortcutLayer();
    flush();
    await waitFor(() => expect(document.querySelector("[data-work-progress-panel]")).toBeNull());
    view.unmount();
  });

  it("does not leak stale Thread entries when the store holds only a summary", async () => {
    const store = createWorkPlanStore();
    store.seedSummary("g1", "t1", {
      done: 1,
      total: 4,
      doing_count: 1,
      current_title: "Write report",
      updated_at: "2026-01-01T10:05:00.000Z",
    });
    flush();
    const view = threadView({
      workPlans: store,
      messages: [{ ...root, run: "r1" }],
      tasks: [taskOf({ state: "in_progress", active_run: "r1" })],
      summaries: [
        {
          ...summary("t1", []),
          status: "working",
          work_plan: { entries, updated_at: "2026-01-01T10:00:00.000Z" },
        } as ThreadSummary,
        summary("t2", []),
      ],
      onThreads: () => new Promise(() => {}),
    });
    const dock = await waitFor(() =>
      element<HTMLButtonElement>(view.container, "[data-work-progress-dock]"),
    );
    flush(() => fireEvent.click(dock));
    const panel = await waitFor(() => {
      const found = document.querySelector<HTMLElement>("[data-work-progress-panel]");
      if (!found) throw new Error("no progress panel");
      return found;
    });
    expect(panel.querySelector("[data-work-progress-loading]")).toBeTruthy();
    expect(panel.querySelectorAll("[data-work-progress-step]")).toHaveLength(0);
    closeShortcutLayer();
    flush();
    await waitFor(() => expect(document.querySelector("[data-work-progress-panel]")).toBeNull());
    view.unmount();
  });

  it("folds the count into the bound Task notice instead of a second dock row", async () => {
    const store = createWorkPlanStore();
    store.seedPlan("g1", "t1", { entries, updated_at: "2026-01-01T10:00:00.000Z" });
    flush();
    const view = threadView({
      workPlans: store,
      tasks: [
        taskOf({
          state: "blocked",
          state_reason: "Waiting on PR-2",
          active_run: null,
        }),
      ],
      summaries: [{ ...summary("t1", []), status: "idle" }, summary("t2", [])],
    });
    const count = await waitFor(() =>
      view.getByRole<HTMLButtonElement>("button", { name: "Work progress · 2/4" }),
    );
    expect(count.textContent).toContain("2/4");
    expect(count.getAttribute("aria-haspopup")).toBe("dialog");
    expect(view.container.querySelector("[data-work-progress-dock]")).toBeNull();

    flush(() => fireEvent.click(count));
    const panel = await waitFor(() => {
      const found = document.querySelector<HTMLElement>("[data-work-progress-panel]");
      if (!found) throw new Error("no progress panel");
      return found;
    });
    expect(panel.textContent).toContain("Work progress");
    expect(panel.textContent).toContain("Waiting on PR-2");
    expect(within(panel).queryByRole("button", { name: "Clear progress" })).toBeNull();
    closeShortcutLayer();
    flush();
    await waitFor(() => expect(document.querySelector("[data-work-progress-panel]")).toBeNull());
    view.unmount();
  });
});
