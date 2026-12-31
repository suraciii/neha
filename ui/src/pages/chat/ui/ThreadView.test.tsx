import { cleanup, fireEvent, render, waitFor, within } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type {
  Account,
  AttentionEntry,
  Bot,
  CommandResultMap,
  Commands,
  FileSummary,
  Group,
  GroupApproval,
  Message,
  QuestionView,
  RunActivity,
  TaskView,
  ThreadSummary,
  VaultRequest,
} from "@/shared/api";
import { ProtocolError } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import type { BackgroundProcessItem } from "@/shared/lib/computers";
import { fileOf } from "@/test/builders";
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
    background?: NonNullable<ThreadSummary["background"]>;
    credentials?: VaultRequest[];
    processes?: CommandResultMap["background_process_list"]["sessions"];
    questions?: Record<string, QuestionView>;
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
    mobile?: boolean;
    files?: Record<string, FileSummary>;
    onRetryQuestions?: () => void;
    onSend?: ChatFlatProps["onSend"];
    holdRead?: Promise<void>;
    parentMessages?: Message[];
    onRead?: (args?: Record<string, unknown>) => Promise<unknown>;
    tasks?: TaskView[];
    summaries?: ThreadSummary[];
    locateMessage?: () => { thread: string; message: string; seq: number } | null;
    onNoteThreads?: (messages: Message[]) => void;
    runThreadOf?: (run: string) => string | undefined;
    onRefreshThreads?: () => Promise<ThreadSummary[] | null>;
    threadCache?: ThreadCache;
  } = {},
) {
  const command = vi.fn(async (name: string, args?: Record<string, unknown>) => {
    // A list answer is a fresh wire object every time, never the fixture the
    // previous answer handed back.
    if (name === "background_process_list") {
      return { sessions: (options.processes ?? []).map((session) => ({ ...session })) };
    }
    if (name === "conversation_read") {
      if (options.onRead) return await options.onRead(args);
      if (options.holdRead) await options.holdRead;
      return { messages: options.messages ?? [root], has_more: false };
    }
    if (name === "subagent_stop") {
      return { subagent: args?.subagent, status: "cancelled", runs: ["sub1"] };
    }
    if (name === "run_stop") {
      return { run: args?.run, status: "cancelled" };
    }
    if (name === "task_promote") {
      return {
        task: "task-promoted",
        message: args?.message ?? "t1",
        state: args?.state ?? "draft",
      };
    }
    throw new Error(`unexpected command ${name}`);
  });
  const commands = { command } as unknown as Commands;
  const [thread, setThread] = createSignal("t1");
  const [tasks, setTasks] = createSignal<TaskView[]>(options.tasks ?? []);
  const [threadBackground, setThreadBackground] = createSignal(options.background ?? background);
  const [groupMessageVersion, setGroupMessageVersion] = createSignal(0);
  const viewer = options.account ?? account;
  const decideQuestion = vi.fn(options.decideQuestion ?? (() => undefined));
  const base = {
    conversationId: "g1:t1",
    conversationLoaded: true,
    account: viewer,
    users: [],
    commands,
    pageEvents: 0,
    bot: null,
    chat: null,
    group: options.group ?? group,
    bots: [bot],
    groupApprovals: options.groupApprovals ?? [],
    activities: options.activities ?? [],
    attentionEntries: options.attentionEntries ?? [],
    computer: null,
    localComputerId: null,
    messages: options.parentMessages ?? [],
    files: options.files ?? {},
    approvals: [],
    credentials: options.credentials ?? [],
    questions: options.questions ?? {},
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
  };
  const flat = {
    ...base,
    get groupMessageVersion() {
      return groupMessageVersion();
    },
    get mobile() {
      return options.mobile;
    },
  };
  const Harness = () => (
    <ChatViewProvider value={chatPortsFromFlat(flat)}>
      <ThreadView
        group={base.group}
        thread={thread()}
        summaries={options.summaries ?? [summary("t1", threadBackground()), summary("t2", [])]}
        tasks={tasks()}
        onEditTask={() => {}}
        onTaskChanged={() => {}}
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
    setThreadBackground,
    setGroupMessageVersion,
    decideQuestion,
  };
}

afterEach(() => {
  cleanup();
  Reflect.deleteProperty(navigator, "clipboard");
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
    // header carries the same warm jump capsule.
    await waitFor(() => expect(view.container.querySelector(".credential")).toBeTruthy());
    const jump = view.getByRole("button", { name: "Credential needed" });
    expect(jump.textContent).toContain("Credential needed");
    expect(view.container.textContent).not.toContain("Waiting");
  });
});

describe("ThreadView question dock and editor", () => {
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

  it("replaces the ordinary composer with one dock and submits a targeted Question decision", async () => {
    const view = threadView({
      messages: [root, questionMessage],
      questions: { q1: question },
    });
    await waitFor(() => expect(view.container.querySelector(".question-dock")).toBeTruthy());
    expect(
      element(view.container, ".thread-view__composer").classList.contains(
        "thread-view__composer--hidden",
      ),
    ).toBe(true);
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
    ).toBe(true);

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
    ).toBe(true);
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
    ).toBe(true);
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
    expect(view.container.querySelector(".thread-view__close")).toBeTruthy();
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
    .fn<() => Promise<ThreadSummary[]>>()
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
    onRefreshThreads: refreshed,
  });
  const stop = await waitFor(() => element<HTMLButtonElement>(view.container, ".chat__job-stop"));
  flush(() => fireEvent.click(stop));
  await waitFor(() => expect(view.command).toHaveBeenCalledWith("run_stop", { run: "main-1" }));
  await waitFor(() =>
    expect(view.command).toHaveBeenCalledWith("subagent_stop", { subagent: "s1" }),
  );
  expect(refreshed).toHaveBeenCalled();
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
    onRefreshThreads: async () => [summary("t1", []), summary("t2", [])],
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

it("keeps a stop retryable when the Thread background refresh cannot confirm", async () => {
  const current = summary("t1", [
    { subagent: "s1", title: "Research", status: "running", run: "sub1", can_stop: true },
  ]);
  const refresh = vi
    .fn<() => Promise<ThreadSummary[] | null>>()
    .mockImplementationOnce(async () => {
      current.background = [];
      return null;
    })
    .mockResolvedValueOnce([current, summary("t2", [])]);
  const view = threadView({
    background: [
      { subagent: "s1", title: "Research", status: "running", run: "sub1", can_stop: true },
    ],
    summaries: [current, summary("t2", [])],
    onRefreshThreads: refresh,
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
          plan: [],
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
          plan: [],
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
          plan: [],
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
          plan: [],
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
  it("transitions a Draft Task to Ready from the Thread status bar", async () => {
    const draftTask: TaskView = {
      task: "task-1",
      group: "g1",
      root_message: "t1",
      thread: "t1",
      title: "Align rollout",
      owner: "u1",
      assignee: "b1",
      tags: [],
      needs: [],
      state: "draft",
      active_run: null,
      claimed_by: null,
      created: "2026-01-01T09:00:00.000Z",
      changed_seq: "1",
    };
    const view = threadView({ tasks: [draftTask], background: [] });
    view.command.mockImplementation(async (name: string, args?: Record<string, unknown>) => {
      if (name === "background_process_list") return { sessions: [] };
      if (name === "conversation_read") return { messages: [root], has_more: false };
      if (name === "task_set_state") return { task: args?.task, state: args?.state };
      throw new Error(`unexpected command ${name}`);
    });
    const bar = await waitFor(() => {
      const found = view.container.querySelector<HTMLElement>('[data-thread-task="task-1"]');
      if (!found) throw new Error("no thread task bar");
      return found;
    });
    expect(bar.textContent).toContain("Draft");
    const readyButton = [...bar.querySelectorAll<HTMLButtonElement>("button")].find(
      (button) => button.textContent?.trim() === "Start",
    );
    if (!readyButton) throw new Error("no Start button on Draft Task bar");
    flush(() => fireEvent.click(readyButton));
    await waitFor(() =>
      expect(view.command).toHaveBeenCalledWith("task_set_state", {
        task: "task-1",
        state: "ready",
      }),
    );
  });

  it("reopens completed Tasks and retries failed Tasks while canceled Tasks offer neither", async () => {
    const baseTask: TaskView = {
      task: "task-1",
      group: "g1",
      root_message: "t1",
      thread: "t1",
      title: "Align rollout",
      owner: "u1",
      assignee: "b1",
      tags: [],
      needs: [],
      state: "completed",
      active_run: null,
      claimed_by: null,
      created: "2026-01-01T09:00:00.000Z",
      changed_seq: "1",
    };
    for (const [state, label] of [
      ["completed", "Reopen Task"],
      ["failed", "Retry"],
    ] as const) {
      const view = threadView({ tasks: [{ ...baseTask, state }], background: [] });
      view.command.mockImplementation(async (name: string, args?: Record<string, unknown>) => {
        if (name === "background_process_list") return { sessions: [] };
        if (name === "conversation_read") return { messages: [root], has_more: false };
        if (name === "task_reopen") return { task: args?.task, state: "ready" };
        if (name === "task_set_state") return { task: args?.task, state: args?.state };
        throw new Error(`unexpected command ${name}`);
      });
      const bar = await waitFor(() => {
        const found = view.container.querySelector<HTMLElement>('[data-thread-task="task-1"]');
        if (!found) throw new Error("no thread task bar");
        return found;
      });
      const button = within(bar).getByRole("button", { name: label });
      if (state === "failed") {
        expect(button.className).toContain("btn--primary");
      } else {
        expect(button.className).toContain("btn--quiet");
      }
      flush(() => fireEvent.click(button));
      if (state === "failed") {
        await waitFor(() =>
          expect(view.command).toHaveBeenCalledWith("task_reopen", { task: "task-1" }),
        );
      } else {
        await waitFor(() =>
          expect(view.command).toHaveBeenCalledWith("task_set_state", {
            task: "task-1",
            state: "in_progress",
          }),
        );
        expect(view.command).not.toHaveBeenCalledWith("task_reopen", expect.anything());
      }
      cleanup();
    }

    const canceled = threadView({
      tasks: [{ ...baseTask, state: "canceled" }],
      background: [],
    });
    const canceledBar = await waitFor(() => {
      const found = canceled.container.querySelector<HTMLElement>('[data-thread-task="task-1"]');
      if (!found) throw new Error("no canceled thread task bar");
      return found;
    });
    expect(within(canceledBar).queryByRole("button", { name: /Reopen Task|Retry/ })).toBeNull();
  });

  it("marks a Task complete directly, and asks inline first while an active Run exists", async () => {
    const baseTask: TaskView = {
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
    };

    const idle = threadView({ tasks: [baseTask], background: [] });
    idle.command.mockImplementation(async (name: string, args?: Record<string, unknown>) => {
      if (name === "background_process_list") return { sessions: [] };
      if (name === "conversation_read") return { messages: [root], has_more: false };
      if (name === "task_complete") return { task: args?.task, state: "completed" };
      throw new Error(`unexpected command ${name}`);
    });
    const idleBar = await waitFor(() => {
      const found = idle.container.querySelector<HTMLElement>('[data-thread-task="task-1"]');
      if (!found) throw new Error("no thread task bar");
      return found;
    });
    flush(() => fireEvent.click(within(idleBar).getByRole("button", { name: "Mark complete" })));
    await waitFor(() =>
      expect(idle.command).toHaveBeenCalledWith("task_complete", { task: "task-1" }),
    );
    cleanup();

    const running = threadView({
      tasks: [{ ...baseTask, state: "claimed", active_run: "run-1", claimed_by: "b1" }],
      background: [],
    });
    running.command.mockImplementation(async (name: string, args?: Record<string, unknown>) => {
      if (name === "background_process_list") return { sessions: [] };
      if (name === "conversation_read") return { messages: [root], has_more: false };
      if (name === "task_complete") return { task: args?.task, state: "completed" };
      throw new Error(`unexpected command ${name}`);
    });
    const runningBar = await waitFor(() => {
      const found = running.container.querySelector<HTMLElement>('[data-thread-task="task-1"]');
      if (!found) throw new Error("no thread task bar");
      return found;
    });
    flush(() => fireEvent.click(within(runningBar).getByRole("button", { name: "Mark complete" })));
    await waitFor(() =>
      expect(runningBar.textContent).toContain(
        "This task is still in progress. Marking it complete will stop work on it.",
      ),
    );
    expect(running.command).not.toHaveBeenCalledWith("task_complete", expect.anything());
    const confirm = within(runningBar).getByRole("button", { name: "Mark complete" });
    flush(() => fireEvent.click(confirm));
    await waitFor(() =>
      expect(running.command).toHaveBeenCalledWith("task_complete", { task: "task-1" }),
    );
  });

  it("lazily loads the state timeline on expand, refreshes on changed_seq, and renders the attribution cases", async () => {
    const baseTask: TaskView = {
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
    };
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
    let currentTask: TaskView = { ...baseTask, state_history: firstHistory };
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
    const bar = await waitFor(() => {
      const found = view.container.querySelector<HTMLElement>('[data-thread-task="task-1"]');
      if (!found) throw new Error("no thread task bar");
      return found;
    });
    const details = () => bar.querySelector<HTMLDetailsElement>("[data-task-history]");
    const summary = () => {
      const found = details()?.querySelector<HTMLElement>("summary");
      if (!found) throw new Error("no state history trigger");
      return found;
    };

    expect(showCalls).toBe(0);
    expect(details()?.open).toBe(false);
    flush(() => fireEvent.click(summary()));
    await waitFor(() => expect(showCalls).toBe(1));
    await waitFor(() =>
      expect(bar.textContent).toContain("Resumed automatically after your reply"),
    );
    expect(bar.textContent).toContain("Runtime");
    expect(bar.textContent).toContain("Scout");
    expect(bar.textContent).toContain("You");
    expect(bar.textContent).toContain("Waiting on owner D1–D2");
    const creationRow = bar.querySelector('[data-history-seq="1"]');
    expect(creationRow?.textContent).toContain("Runtime");
    expect(creationRow?.textContent).not.toContain("Member");
    expect(creationRow?.textContent).not.toContain("undefined");

    // A changed_seq while the panel is open refreshes the timeline once.
    currentTask = {
      ...baseTask,
      changed_seq: "2",
      state_history: [
        ...firstHistory,
        {
          seq: "5",
          at: "2026-01-01T09:20:00.000Z",
          from: "in_progress",
          to: "completed",
          source: "bot",
          actor: "b1",
          reason: "Delivered",
        },
      ],
    };
    flush(() => view.setTasks([currentTask]));
    await waitFor(() => expect(showCalls).toBe(2));
    await waitFor(() => expect(bar.textContent).toContain("Delivered"));

    // Collapsing stops refreshes; reopening with the same changed_seq reuses
    // the loaded timeline, while a later changed_seq refreshes again.
    flush(() => fireEvent.click(summary()));
    expect(details()?.open).toBe(false);
    currentTask = { ...currentTask, changed_seq: "3" };
    flush(() => view.setTasks([currentTask]));
    await Promise.resolve();
    expect(showCalls).toBe(2);
    flush(() => fireEvent.click(summary()));
    await waitFor(() => expect(showCalls).toBe(3));
    flush(() => fireEvent.click(summary()));
    flush(() => fireEvent.click(summary()));
    await Promise.resolve();
    expect(showCalls).toBe(3);

    // A pre-timeline Task with no state_history degrades to the empty state.
    currentTask = { ...baseTask, changed_seq: "4" };
    flush(() => view.setTasks([currentTask]));
    await waitFor(() => expect(showCalls).toBe(4));
    await waitFor(() => expect(bar.textContent).toContain("No state changes recorded yet."));
    expect(bar.textContent).not.toContain("undefined");
  });

  it("shows a timeline error and retries task_show when the reader asks", async () => {
    const task: TaskView = {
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
    };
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
    const bar = await waitFor(() => {
      const found = view.container.querySelector<HTMLElement>('[data-thread-task="task-1"]');
      if (!found) throw new Error("no thread task bar");
      return found;
    });
    const details = bar.querySelector<HTMLDetailsElement>("[data-task-history]");
    const summary = details?.querySelector<HTMLElement>("summary");
    if (!summary) throw new Error("no state history trigger");
    flush(() => fireEvent.click(summary));
    await waitFor(() => expect(showCalls).toBe(1));
    await waitFor(() => expect(within(bar).getByRole("alert")).toBeTruthy());
    expect(within(bar).getByRole("alert").textContent).not.toBe("");
    expect(bar.textContent).not.toContain("Recovered reason");
    flush(() => fireEvent.click(within(bar).getByRole("button", { name: "Retry" })));
    await waitFor(() => expect(showCalls).toBe(2));
    await waitFor(() => expect(bar.textContent).toContain("Recovered reason"));
    expect(within(bar).queryByRole("alert")).toBeNull();
  });

  it("drops an in-flight timeline response after switching Threads", async () => {
    const baseTask: TaskView = {
      task: "task-1",
      group: "g1",
      root_message: "t1",
      thread: "t1",
      title: "First thread",
      owner: "u1",
      assignee: "b1",
      tags: [],
      needs: [],
      state: "in_progress",
      active_run: null,
      claimed_by: null,
      created: "2026-01-01T09:00:00.000Z",
      changed_seq: "1",
    };
    const task2: TaskView = {
      ...baseTask,
      task: "task-2",
      root_message: "t2",
      thread: "t2",
      title: "Second thread",
    };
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
    const view = threadView({ tasks: [baseTask, task2], background: [] });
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
          return { ...baseTask, state_history: historyWith("Fresh first thread reason") };
        }
        if (args?.task === "task-2") {
          return { ...task2, state_history: historyWith("Second thread reason") };
        }
      }
      throw new Error(`unexpected command ${name}`);
    });
    const barFor = (taskId: string) =>
      waitFor(() => {
        const found = view.container.querySelector<HTMLElement>(`[data-thread-task="${taskId}"]`);
        if (!found) throw new Error(`no bar for ${taskId}`);
        return found;
      });
    const bar1 = await barFor("task-1");
    const summaryOf = (bar: HTMLElement) => {
      const found = bar.querySelector<HTMLElement>("[data-task-history] summary");
      if (!found) throw new Error("no state history trigger");
      return found;
    };
    flush(() => fireEvent.click(summaryOf(bar1)));
    await waitFor(() => expect(showCalls).toBe(1));

    flush(() => view.setThread("t2"));
    const bar2 = await barFor("task-2");
    flush(() => fireEvent.click(summaryOf(bar2)));
    await waitFor(() => expect(showCalls).toBe(2));
    await waitFor(() => expect(bar2.textContent).toContain("Second thread reason"));

    resolveOld?.({ ...baseTask, state_history: historyWith("Stale first thread reason") });
    await Promise.resolve();
    await Promise.resolve();
    expect(bar2.textContent).toContain("Second thread reason");
    expect(bar2.textContent).not.toContain("Stale first thread reason");
    expect(showCalls).toBe(2);

    flush(() => view.setThread("t1"));
    const bar1Again = await barFor("task-1");
    flush(() => fireEvent.click(summaryOf(bar1Again)));
    await waitFor(() => expect(showCalls).toBe(3));
    await waitFor(() => expect(bar1Again.textContent).toContain("Fresh first thread reason"));
    expect(bar1Again.textContent).not.toContain("Stale first thread reason");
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
          plan: [],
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
          plan: [],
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
          plan: [],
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
    const found = container.querySelector<HTMLElement>('section[aria-label="Threads"]');
    if (!found) throw new Error("no phone Thread origin bar");
    return found;
  }

  it("folds the root into an origin bar on a phone and toggles it in place", async () => {
    const view = threadView({ mobile: true, messages: [root, reply] });
    const bar = await waitFor(() => originBar(view.container));
    expect(bar.dataset.expanded).toBe("false");
    expect(bar.textContent).toContain("Research this");
    expect(bar.textContent).toMatch(/Ada · \d{1,2}:\d{2}/);
    expect(bar.querySelector("use[href='/sprite.svg#i-chevron-down']")).toBeTruthy();
    // The mobile root stays out of the reply stream.
    expect(view.container.querySelector('article[data-message="t1"]')).toBeNull();
    const toggle = element<HTMLButtonElement>(bar, "button");
    flush(() => fireEvent.click(toggle));
    await waitFor(() => expect(bar.dataset.expanded).toBe("true"));
    expect(toggle.getAttribute("aria-expanded")).toBe("true");
    expect(bar.querySelector("use[href='/sprite.svg#i-chevron-up']")).toBeTruthy();
  });

  it("chips a verified Bot mention in the folded origin bar", async () => {
    const mentionRoot: Message = { ...root, text: "Ask @Scout to verify", mentions: ["b1"] };
    const view = threadView({ mobile: true, messages: [mentionRoot, reply] });
    const bar = await waitFor(() => originBar(view.container));
    const toggle = element<HTMLButtonElement>(bar, "button");
    expect(toggle.textContent).toContain("Ask @Scout to verify");
    const token = view.getByText("@Scout");
    expect(toggle.contains(token)).toBe(true);
  });

  it("shows the compact origin bar only for a phone Thread", async () => {
    const view = threadView({ messages: [root, reply] });
    await waitFor(() =>
      expect(view.container.querySelector('article[data-message="t1"]')).toBeTruthy(),
    );
    expect(view.container.querySelector('section[aria-label="Threads"]')).toBeNull();
  });

  it("shows the phone overflow trigger only when a Thread menu action is available", async () => {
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
    expect(archived.queryByRole("button", { name: "More actions" })).toBeNull();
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
    const form = element<HTMLFormElement>(view.container, "form");
    expect(form.closest("[inert]")).toBeTruthy();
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

  it("opens the lightbox for index 0 and index 1 images in the mobile origin bar and restores focus on close", async () => {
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
    flush(() => fireEvent.click(within(singleBar).getByRole("button", { expanded: false })));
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
    flush(() => fireEvent.click(within(pairBar).getByRole("button", { expanded: false })));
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
    expect(pdfView.queryByRole("region", { name: "Threads" })).toBeNull();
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
    expect(mixedView.queryByRole("region", { name: "Threads" })).toBeNull();
    expect(mixedView.container.textContent).toContain("brief.pdf");
    mixedView.unmount();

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

  it("shows the user's question in the mobile Thread origin bar instead of raw screen-context markup", async () => {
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
    const view = threadView({ mobile: true, messages: [screenRoot, reply] });
    const bar = await waitFor(() => originBar(view.container));
    expect(bar.textContent).toContain("Why did CI fail?");
    expect(bar.textContent).not.toContain("[Screen context:");
    view.unmount();

    const contextOnlyRoot: Message = {
      ...root,
      text: ["[Screen context: Preview — Exam #12]", "Formula snippet"].join("\n"),
    };
    const contextOnly = threadView({ mobile: true, messages: [contextOnlyRoot, reply] });
    const contextBar = await waitFor(() => originBar(contextOnly.container));
    expect(contextBar.textContent).toContain("Preview — Exam #12");
    expect(contextBar.textContent).not.toContain("[Screen context:");
  });

  it("shows Working in the Thread header when a coding session is active on an idle summary and renders Start as a quiet button on draft Tasks", async () => {
    const draftTask: TaskView = {
      task: "task-1",
      group: group.id,
      root_message: "t1",
      thread: "t1",
      title: "Product design",
      owner: account.id,
      assignee: bot.id,
      tags: [],
      needs: [],
      state: "draft",
      active_run: null,
      claimed_by: null,
      created: "2026-04-06T00:00:00Z",
      changed_seq: "2",
    };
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
    const view = threadView({
      background: [],
      messages: [root, reply],
      tasks: [draftTask],
      processes: [runningCoding],
    });
    await waitFor(() => expect(view.getByText("Working")).toBeTruthy());
    expect(view.queryByText("Idle")).toBeNull();
    const startBtn = view.getByRole("button", { name: "Start" });
    expect(startBtn.className).not.toContain("btn--primary");
    view.unmount();

    // Even before the Thread summary arrives, an active coding session still
    // surfaces "Working" in the Thread header instead of hiding it.
    const noSummaryView = threadView({
      background: [],
      summaries: [],
      messages: [root, reply],
      tasks: [draftTask],
      processes: [runningCoding],
    });
    await waitFor(() => expect(noSummaryView.getByText("Working")).toBeTruthy());
  });

  it("shows the explicit Task title on the mobile origin bar and reveals the full root message on expand, or shows it in the mobile header when the root is not collapsible", async () => {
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
    const bar = await waitFor(() => originBar(view.container));
    expect(within(bar).getByText("Fix mobile header title")).toBeTruthy();
    expect(within(bar).queryByText(/look at this screenshot/)).toBeNull();
    flush(() => fireEvent.click(within(bar).getByRole("button", { expanded: false })));
    await waitFor(() => expect(within(bar).getByText(/look at this screenshot/)).toBeTruthy());
    expect(within(bar).getByText("@Scout")).toBeTruthy();
    view.unmount();

    // When the root carries a Card (not collapsible into `.thread-root`), the
    // mobile header still renders the explicit Task title as its heading.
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
    await waitFor(() =>
      expect(
        nonCollapsible.getByRole("heading", { level: 2, name: "Fix mobile header title" }),
      ).toBeTruthy(),
    );
  });
});

describe("ThreadView detail task menu", () => {
  const baseTask: TaskView = {
    task: "task-1",
    group: "g1",
    root_message: "t1",
    thread: "t1",
    title: "Align rollout",
    owner: "u1",
    assignee: "b1",
    tags: ["design"],
    needs: [],
    state: "draft",
    active_run: null,
    claimed_by: null,
    created: "2026-01-01T09:00:00.000Z",
    changed_seq: "1",
  };

  it("opens the Thread More sheet with task actions and sets a Draft Task ready", async () => {
    const view = threadView({ mobile: true, tasks: [baseTask], messages: [root] });
    view.command.mockImplementation(async (name: string, args?: Record<string, unknown>) => {
      if (name === "background_process_list") return { sessions: [] };
      if (name === "conversation_read") return { messages: [root], has_more: false };
      if (name === "task_set_state") return { task: args?.task, state: args?.state };
      throw new Error(`unexpected command ${name}`);
    });
    await waitFor(() =>
      expect(view.container.querySelector('[data-thread-task="task-1"]')).toBeTruthy(),
    );
    flush(() => fireEvent.click(view.getByRole("button", { name: "More actions" })));
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeTruthy());
    expect(document.querySelector('[class~="popover--sheet"]')).toBeTruthy();
    expect(document.querySelector('[data-task-menu-action="edit"]')).toBeTruthy();
    const ready = document.querySelector<HTMLButtonElement>('[data-task-menu-action="set-ready"]');
    if (!ready) throw new Error("no set-ready task action");
    flush(() => fireEvent.click(ready));
    await waitFor(() =>
      expect(view.command).toHaveBeenCalledWith("task_set_state", {
        task: "task-1",
        state: "ready",
      }),
    );
  });

  it("renders a completed Task state as a flat check instead of a green badge", async () => {
    const view = threadView({
      tasks: [{ ...baseTask, state: "completed" }],
      messages: [root],
    });
    const state = await waitFor(() => {
      const found = view.container.querySelector<HTMLElement>('[data-task-state="completed"]');
      if (!found) throw new Error("no completed task state");
      return found;
    });
    expect(state.className).not.toContain("badge");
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
});
