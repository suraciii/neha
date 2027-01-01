import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { createSignal, flush, Show } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { createThreadCache } from "@/pages/chat/model/threadCache";
import type {
  Account,
  Approval,
  Bot,
  Commands,
  Computer,
  Group,
  Message,
  TaskView,
  VaultEntry,
  VaultRequest,
} from "@/shared/api";
import { ProtocolError } from "@/shared/api";
import { setLocale, t } from "@/shared/i18n";
import TaskThread from "./TaskThread";

const account: Account = { id: "u1", display_name: "Ada", is_admin: true, role: "owner" };

const task: TaskView = {
  task: "t1",
  group: "g1",
  root_message: "m1",
  thread: "m1",
  owner: "u1",
  assignee: null,
  tags: [],
  needs: [],
  state: "ready",
  active_run: null,
  claimed_by: null,
  created: "2026-01-01T09:00:00.000Z",
  changed_seq: "1",
};

function message(id: string, text: string, author = "u1"): Message {
  return {
    id,
    chat: "g1",
    author: { kind: "user", id: author },
    acting: author,
    text,
    file: null,
    at: "2026-01-01T09:00:00.000Z",
    seq: id,
    run: null,
  };
}

const messages = [
  message("m1", "The task"),
  message("m2", "Follow up **text**", "u2"),
  message("m3", ""),
];

function threadCommands(
  list: Message[] = messages,
  approvals: Approval[] = [],
  decideGate?: () => Promise<void>,
  runShow?: Record<string, unknown>,
): Commands {
  const command = vi.fn(async (name: string, args?: Record<string, unknown>) => {
    if (name === "conversation_read") return { messages: list, has_more: false };
    if (name === "run_show") return runShow ?? {};
    if (name === "approval_list") return approvals;
    if (name === "question_list") return [];
    if (name === "approval_decide") {
      if (decideGate) await decideGate();
      const card = approvals.find((known) => known.approval === args?.approval);
      if (card) card.decided = args?.allow === true;
      return {};
    }
    return {};
  });
  return { command } as unknown as Commands;
}

const runBot = { id: "b1", owner: "u1", name: "Scout", computer: "p5" } as unknown as Bot;

function hostedComputer(overrides: Partial<Computer> = {}): Computer {
  return {
    id: "p5",
    owner: "u1",
    kind: "hosted",
    online: false,
    working_dir: "/hosted",
    name: "Default Computer",
    sharing: "shared",
    space: false,
    screen: true,
    app_control: false,
    permissions: [],
    asleep: false,
    starting: true,
    queued: true,
    supports_grants: false,
    supports_full_access: false,
    supports_cwd: false,
    path_style: "posix",
    ...overrides,
  } as Computer;
}

function localComputer(overrides: Partial<Computer> = {}): Computer {
  return {
    id: "l1",
    owner: "u1",
    kind: "local",
    online: true,
    working_dir: "/Users/ada",
    name: "Studio Laptop",
    sharing: "exclusive",
    space: false,
    screen: false,
    app_control: false,
    permissions: [],
    asleep: false,
    starting: false,
    supports_grants: true,
    supports_full_access: false,
    supports_cwd: false,
    path_style: "posix",
    ...overrides,
  } as Computer;
}

const claimedTask: TaskView = {
  ...task,
  state: "claimed",
  active_run: "r1",
  claimed_by: "b1",
};

interface ThreadOptions {
  kind?: "board" | "group";
  task?: TaskView;
  account?: Account;
  bots?: Bot[];
  computers?: Computer[];
  onOpenBotComputerSettings?: (botId: string) => void;
  onOpenComputers?: () => void;
  approvals?: Approval[];
  soloOwner?: boolean;
  archived?: boolean;
  canPost?: boolean;
  decideGate?: () => Promise<void>;
  credentials?: VaultRequest[];
  vaultEntries?: VaultEntry[];
  commands?: Commands;
  onVaultChanged?: () => void;
  onChanged?: () => void;
  runShow?: Record<string, unknown>;
  focusWait?: { id: string; kind: "approval" | "credential" | "question" | "control" };
  liveActivity?: "waiting" | "running" | "failed" | "idle";
  onOpenGroupBoard?: (group: string) => void;
  onOpenAllTasks?: () => void;
  onOpenAction?: (target: unknown) => Promise<string | null> | string | null;
  groups?: Group[];
}

function renderThread(list: Message[] = messages, options: ThreadOptions = {}) {
  const approvals = (options.approvals ?? []).map((card) => ({ ...card }));
  const commands =
    options.commands ?? threadCommands(list, approvals, options.decideGate, options.runShow);
  const command = commands.command as unknown as ReturnType<typeof vi.fn>;
  const view = render(() => (
    <TaskThread
      kind={options.kind ?? "group"}
      containerId="g1"
      task={options.task ?? task}
      account={options.account ?? account}
      users={[]}
      bots={options.bots ?? []}
      computers={options.computers ?? []}
      deletedBots={[]}
      files={{}}
      credentials={options.credentials ?? []}
      vaultEntries={options.vaultEntries ?? []}
      commands={commands}
      events={() => 0}
      pageEvents={0}
      soloLocal
      soloOwner={options.soloOwner ?? true}
      archived={options.archived ?? false}
      canPost={options.canPost ?? true}
      tasks={[]}
      titles={{}}
      tasksError={null}
      onRetryTasks={() => {}}
      refreshKey={0}
      onVaultChanged={options.onVaultChanged ?? (() => {})}
      onOpenBotChat={() => {}}
      onOpenBotComputerSettings={options.onOpenBotComputerSettings}
      onOpenComputers={options.onOpenComputers}
      onOpenPage={() => {}}
      onOpenTask={() => {}}
      onChanged={options.onChanged ?? (() => {})}
      focusWait={options.focusWait}
      liveActivity={options.liveActivity}
      onOpenGroupBoard={options.onOpenGroupBoard}
      onOpenAllTasks={options.onOpenAllTasks}
      onOpenAction={options.onOpenAction}
      groups={options.groups}
    />
  ));
  return { view, commands, command, approvals };
}

// jsdom has no matchMedia; this stands in as a narrow phone viewport.
function withNarrowViewport(run: () => void): void {
  const original = Object.getOwnPropertyDescriptor(window, "matchMedia");
  Object.defineProperty(window, "matchMedia", {
    configurable: true,
    value: (query: string) => ({
      matches: query.includes("900px"),
      media: query,
      onchange: null,
      addListener: vi.fn(),
      removeListener: vi.fn(),
      addEventListener: vi.fn(),
      removeEventListener: vi.fn(),
      dispatchEvent: vi.fn(),
    }),
  });
  try {
    run();
  } finally {
    if (original) Object.defineProperty(window, "matchMedia", original);
    else Reflect.deleteProperty(window, "matchMedia");
  }
}

beforeEach(() => {
  setLocale("en-US");
});

afterEach(() => {
  cleanup();
  vi.useRealTimers();
  document.body.replaceChildren();
  Reflect.deleteProperty(navigator, "clipboard");
  setLocale("en-US");
});

describe("TaskThread message copy", () => {
  it("copies one message's text from a light hover control and never hijacks the native menu", async () => {
    const writeText = vi.fn(async (_text: string) => {});
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { writeText },
    });
    const { view } = renderThread();
    await waitFor(() =>
      expect(view.container.querySelectorAll(".task-dialog__message")).toHaveLength(3),
    );

    const rows = [...view.container.querySelectorAll<HTMLElement>(".task-dialog__message")];
    const copies = [
      ...view.container.querySelectorAll<HTMLButtonElement>(".task-dialog__message-copy"),
    ];
    // A textless message has no copy control.
    expect(copies).toHaveLength(2);
    const copy = copies[0];
    if (!copy) throw new Error("no copy control");
    const firstRow = rows[0];
    if (!firstRow) throw new Error("no message rows");
    expect(copy.getAttribute("aria-label")).toBe("Copy message");

    flush(() => fireEvent.click(copy));
    await waitFor(() => expect(writeText).toHaveBeenCalledWith("The task"));
    await waitFor(() => expect(copy.getAttribute("aria-label")).toBe("Message copied"));
    expect(copy.getAttribute("data-state")).toBe("copied");
    expect(firstRow.querySelector("[role='status']")?.textContent).toBe("Message copied");

    // The message itself carries no custom context menu.
    const text = firstRow.querySelector<HTMLElement>(".task-dialog__text");
    if (!text) throw new Error("no message text");
    for (const target of [firstRow, text]) {
      const event = new MouseEvent("contextmenu", {
        bubbles: true,
        cancelable: true,
        button: 2,
        clientX: 20,
        clientY: 30,
      });
      flush(() => target.dispatchEvent(event));
      expect(event.defaultPrevented).toBe(false);
    }
    expect(document.querySelector("[data-message-menu]")).toBeNull();
    expect(document.querySelector("[role='menu']")).toBeNull();
  });

  it("copies a Bot Markdown message as cleaned rich and plain text", async () => {
    const writeText = vi.fn(async (_text: string) => {});
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { writeText },
    });
    const { view } = renderThread([
      {
        id: "m-bot",
        chat: "g1",
        seq: "1",
        at: "2026-04-01T00:00:00.000Z",
        author: { kind: "bot", id: "b1" },
        acting: "u1",
        text: "Review **ready** for [launch](https://example.com).",
        file: null,
        run: "r1",
      },
    ]);
    await waitFor(() =>
      expect(view.container.querySelectorAll(".task-dialog__message")).toHaveLength(1),
    );
    const copy = view.container.querySelector<HTMLButtonElement>(".task-dialog__message-copy");
    if (!copy) throw new Error("no copy button");
    flush(() => fireEvent.click(copy));
    await waitFor(() =>
      expect(writeText).toHaveBeenCalledWith("Review ready for launch (https://example.com/)."),
    );
  });

  it("shows and copies a coded failure Message in the reader's language", async () => {
    setLocale("zh-CN");
    const writeText = vi.fn(async (_text: string) => {});
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { writeText },
    });
    const raw = "I could not answer: the Provider cut the reply at its output limit";
    const { view } = renderThread([
      {
        id: "m-fail",
        chat: "g1",
        seq: "1",
        at: "2026-04-01T00:00:00.000Z",
        author: { kind: "bot", id: "b1" },
        acting: "u1",
        text: raw,
        file: null,
        run: "r1",
      },
    ]);
    await waitFor(() => expect(view.container.textContent).toContain(t("chat.failure.truncated")));
    expect(view.container.textContent).not.toContain("Provider cut");
    const copy = view.getByRole("button", { name: t("chat.message.copy") });
    flush(() => fireEvent.click(copy));
    await waitFor(() => expect(writeText).toHaveBeenCalledWith(t("chat.failure.truncated")));
  });

  it("localizes a Bot failure root Message in the board Instructions block", async () => {
    setLocale("zh-CN");
    const raw = "The Model returned an empty reply.";
    const botRoot: Message = {
      ...message("m1", raw),
      author: { kind: "bot", id: "b1" },
    };
    const { view } = renderThread([botRoot], {
      kind: "board",
      bots: [runBot],
      task: { ...task, root_message: "m1", thread: "m1", state: "ready" },
    });
    await waitFor(() =>
      expect(view.container.textContent).toContain(t("chat.failure.empty_reply")),
    );
    expect(view.container.textContent).not.toContain(raw);
  });
});

function approvalFixture(id: string, overrides: Partial<Approval> = {}): Approval {
  return {
    approval: id,
    run: "r1",
    bot: "b1",
    chat: "g1",
    thread: "m1",
    action: `action-${id}`,
    step: 1,
    tool: "shell",
    arguments: { command: "git status", summary: "Check status" },
    summary: "shell: git status",
    reason: "rule",
    rule: "r1",
    path_style: "posix",
    acting: "u1",
    decided: null,
    expires_at: null,
    cautions: [],
    seq: "1",
    ...overrides,
  };
}

function approvalDecisions(command: ReturnType<typeof vi.fn>): Array<Record<string, unknown>> {
  return command.mock.calls
    .filter(([name]) => name === "approval_decide")
    .map(([, args]) => args as Record<string, unknown>);
}

describe("TaskThread approval stack", () => {
  it("offers Allow all only on a solo unarchived Board whose whole stack is bulk-answerable", async () => {
    const solo = renderThread(messages, {
      approvals: [approvalFixture("a1"), approvalFixture("a2")],
    });
    await waitFor(() => expect(solo.view.getByRole("button", { name: "Allow all" })).toBeTruthy());
    expect(solo.view.getByText("1 of 2")).toBeTruthy();
    flush(() => fireEvent.click(solo.view.getByRole("button", { name: "Next approval" })));
    expect(solo.view.getByText("2 of 2")).toBeTruthy();
    solo.view.unmount();

    const shared = renderThread(messages, {
      approvals: [approvalFixture("a1"), approvalFixture("a2")],
      soloOwner: false,
    });
    await waitFor(() =>
      expect(shared.view.getByText("A rule you set asks before this action.")).toBeTruthy(),
    );
    expect(shared.view.queryByRole("button", { name: "Allow all" })).toBeNull();
    shared.view.unmount();

    const archived = renderThread(messages, {
      approvals: [approvalFixture("a1"), approvalFixture("a2")],
      archived: true,
    });
    await waitFor(() =>
      expect(archived.view.getByText("A rule you set asks before this action.")).toBeTruthy(),
    );
    expect(archived.view.queryByRole("button", { name: "Allow all" })).toBeNull();
    archived.view.unmount();

    const draft = renderThread(messages, {
      approvals: [
        approvalFixture("a1"),
        approvalFixture("draft", {
          outgoing_draft: {
            source: "email",
            kind: "email",
            values: { to: "ada@example.com", subject: "Update", body: "Hello" },
            binding: {
              flags: { to: "--to", subject: "--subject", body: "--body" },
              keys: { to: "to", subject: "subject", body: "body" },
            },
          },
        }),
      ],
    });
    await waitFor(() =>
      expect(draft.view.getByText("A rule you set asks before this action.")).toBeTruthy(),
    );
    expect(draft.view.queryByRole("button", { name: "Allow all" })).toBeNull();
    draft.view.unmount();

    const dangerous = renderThread(messages, {
      approvals: [
        approvalFixture("a1"),
        approvalFixture("rm", {
          arguments: { command: "rm -rf build/cache", summary: "清理旧缓存" },
          summary: "shell: rm -rf build/cache",
        }),
      ],
    });
    await waitFor(() =>
      expect(dangerous.view.getByText("A rule you set asks before this action.")).toBeTruthy(),
    );
    expect(dangerous.view.queryByRole("button", { name: "Allow all" })).toBeNull();
  });

  it("keeps app-access and foreground consent out of Allow all", async () => {
    for (const reason of ["app_access", "app_foreground"] as const) {
      const run = renderThread(messages, {
        approvals: [
          approvalFixture("a1"),
          approvalFixture("app", {
            reason,
            tool: "app_act",
            summary: "app_act: activate",
            app: {
              app_id: "com.apple.Safari",
              app_name: "Safari",
              also_allow_local: false,
            },
            lasting_scope: {
              app_grant: {
                computer: "p1",
                app_id: "com.apple.Safari",
                app_name: "Safari",
                allow_foreground: reason === "app_foreground",
                also_allow_local: false,
              },
            },
          }),
        ],
      });
      await waitFor(() => expect(run.view.getByText("1 of 2")).toBeTruthy());
      expect(run.view.queryByRole("button", { name: "Allow all" })).toBeNull();
      run.view.unmount();
    }
  });

  it("bulk-allows only waiting cards, skips an already denied card, and disables repeats while submitting", async () => {
    let release!: () => void;
    const gate = new Promise<void>((resolve) => {
      release = resolve;
    });
    let opened = false;
    const run = renderThread(messages, {
      approvals: [
        approvalFixture("denied", { decided: false }),
        approvalFixture("a1"),
        approvalFixture("a2"),
      ],
      decideGate: () => {
        if (opened) return Promise.resolve();
        return gate;
      },
    });
    await waitFor(() => expect(run.view.getByRole("button", { name: "Allow all" })).toBeTruthy());
    const allowAll = run.view.getByRole("button", { name: "Allow all" }) as HTMLButtonElement;
    flush(() => fireEvent.click(allowAll));
    await waitFor(() => expect(approvalDecisions(run.command)).toHaveLength(1));
    expect(approvalDecisions(run.command)[0]).toMatchObject({
      approval: "a1",
      allow: true,
      lasting: false,
    });
    expect(
      (run.view.getByRole("button", { name: "Allow all" }) as HTMLButtonElement).disabled,
    ).toBe(true);
    flush(() => fireEvent.click(run.view.getByRole("button", { name: "Allow all" })));
    expect(approvalDecisions(run.command)).toHaveLength(1);
    opened = true;
    release();
    await waitFor(() => expect(approvalDecisions(run.command)).toHaveLength(2));
    expect(approvalDecisions(run.command)[1]).toMatchObject({
      approval: "a2",
      allow: true,
      lasting: false,
    });
    expect(approvalDecisions(run.command).some((call) => call.approval === "denied")).toBe(false);
  });

  it("keeps a denied card denied when the next cards in the stack are bulk-allowed", async () => {
    const run = renderThread(messages, {
      approvals: [approvalFixture("a1"), approvalFixture("a2"), approvalFixture("a3")],
    });
    await waitFor(() => expect(run.view.getByRole("button", { name: "Deny" })).toBeTruthy());
    flush(() => fireEvent.click(run.view.getByRole("button", { name: "Deny" })));
    await waitFor(() =>
      expect(approvalDecisions(run.command)).toEqual([
        expect.objectContaining({ approval: "a1", allow: false, lasting: false }),
      ]),
    );
    await waitFor(() => expect(run.view.getByRole("button", { name: "Allow all" })).toBeTruthy());
    await waitFor(() => expect(run.view.getByText("1 of 2")).toBeTruthy());
    await waitFor(() =>
      expect(
        (run.view.getByRole("button", { name: "Allow all" }) as HTMLButtonElement).disabled,
      ).toBe(false),
    );
    flush(() => fireEvent.click(run.view.getByRole("button", { name: "Allow all" })));
    await waitFor(() => expect(approvalDecisions(run.command)).toHaveLength(3));
    expect(approvalDecisions(run.command)).toEqual([
      expect.objectContaining({ approval: "a1", allow: false, lasting: false }),
      expect.objectContaining({ approval: "a2", allow: true, lasting: false }),
      expect.objectContaining({ approval: "a3", allow: true, lasting: false }),
    ]);
  });

  it("halts bulk approval and keeps the error banner visible when a card decision fails", async () => {
    const run = renderThread(messages, {
      approvals: [approvalFixture("a1"), approvalFixture("a2")],
      decideGate: () => Promise.reject(new Error("Space offline")),
    });
    await waitFor(() => expect(run.view.getByRole("button", { name: "Allow all" })).toBeTruthy());
    flush(() => fireEvent.click(run.view.getByRole("button", { name: "Allow all" })));
    await waitFor(() => expect(run.view.getByRole("alert")).toBeTruthy());
    expect(approvalDecisions(run.command)).toEqual([
      expect.objectContaining({ approval: "a1", allow: true, lasting: false }),
    ]);
    expect(
      (run.view.getByRole("button", { name: "Allow all" }) as HTMLButtonElement).disabled,
    ).toBe(false);
  });
});

describe("TaskThread queued Hosted Computer", () => {
  const wait = () => t("chat.activity.queuedHint.wait");
  const leave = () => t("chat.activity.queuedHint.leave");
  const separator = () => t("chat.activity.queuedHint.separator");
  const useLocalLink = (computer: string) =>
    t("chat.activity.queuedHint.useLocal.link", { computer });
  const useLocal = (computer: string) =>
    `${t("chat.activity.queuedHint.useLocal.before")}${useLocalLink(computer)}${t("chat.activity.queuedHint.useLocal.after")}`;
  const addLocal = () =>
    `${t("chat.activity.queuedHint.addLocal.before")}${t("chat.activity.queuedHint.addLocal.link")}${t("chat.activity.queuedHint.addLocal.after")}`;

  async function settle(): Promise<void> {
    await vi.advanceTimersByTimeAsync(0);
    flush();
  }

  function queueState(view: { container: HTMLElement }): string {
    return view.container.querySelector(".task-dialog__queue-state")?.textContent ?? "";
  }

  it("keeps the waking phrase for five seconds, then queues and opens the Bot's Computer settings", async () => {
    vi.useFakeTimers();
    const onOpenBotComputerSettings = vi.fn();
    const onOpenComputers = vi.fn();
    const { view, command } = renderThread(messages, {
      task: claimedTask,
      bots: [runBot],
      computers: [hostedComputer(), localComputer()],
      onOpenBotComputerSettings,
      onOpenComputers,
    });
    await settle();
    expect(queueState(view)).toBe("Waking Default Computer…");
    expect(view.container.querySelector(".task-dialog__queue-hint")).toBeNull();

    await vi.advanceTimersByTimeAsync(4999);
    flush();
    expect(queueState(view)).toBe("Waking Default Computer…");
    expect(view.container.querySelector(".task-dialog__queue-hint")).toBeNull();

    await vi.advanceTimersByTimeAsync(1);
    flush();
    expect(queueState(view)).toBe("Waiting to wake Default Computer…");
    const hint = view.container.querySelector<HTMLElement>(".task-dialog__queue-hint");
    expect(hint?.dataset.queueHint).toBe("useLocal");
    expect(hint?.textContent).toBe(`${wait()}${separator()}${useLocal("Studio Laptop")}`);
    expect(hint?.textContent).not.toContain(leave());
    const link = view.container.querySelector<HTMLButtonElement>(".queue-hint__link");
    expect(link).not.toBeNull();
    fireEvent.click(link as HTMLButtonElement);
    expect(onOpenBotComputerSettings).toHaveBeenCalledTimes(1);
    expect(onOpenBotComputerSettings).toHaveBeenCalledWith("b1");
    expect(onOpenComputers).not.toHaveBeenCalled();
    // Opening the Bot's settings never stops the Task's queued Run.
    expect(command.mock.calls.map(([name]) => name)).not.toContain("run_stop");
    expect(view.container.querySelector(".task-dialog__queue")).toBeTruthy();
  });

  it("offers adding a Local Computer on desktop without stopping the queued Run", async () => {
    vi.useFakeTimers();
    const onOpenComputers = vi.fn();
    const { view, command } = renderThread(messages, {
      task: claimedTask,
      bots: [runBot],
      computers: [hostedComputer()],
      onOpenComputers,
    });
    await settle();
    await vi.advanceTimersByTimeAsync(5000);
    flush();
    const hint = view.container.querySelector<HTMLElement>(".task-dialog__queue-hint");
    expect(hint?.dataset.queueHint).toBe("addLocal");
    expect(hint?.textContent).toBe(`${wait()}${separator()}${addLocal()}`);
    expect(hint?.textContent).not.toContain(leave());
    fireEvent.click(view.container.querySelector(".queue-hint__link") as HTMLButtonElement);
    expect(onOpenComputers).toHaveBeenCalledTimes(1);
    expect(command.mock.calls.map(([name]) => name)).not.toContain("run_stop");
  });

  it("keeps the leave sentence on a phone without a Local Computer and for a non-owner", async () => {
    vi.useFakeTimers();
    let phone: ReturnType<typeof renderThread> | null = null;
    withNarrowViewport(() => {
      phone = renderThread(messages, {
        task: claimedTask,
        bots: [runBot],
        computers: [hostedComputer()],
        onOpenComputers: vi.fn(),
      });
    });
    if (phone === null) throw new Error("no narrow TaskThread rendered");
    const narrow = phone as ReturnType<typeof renderThread>;
    await settle();
    await vi.advanceTimersByTimeAsync(5000);
    flush();
    const hint = narrow.view.container.querySelector<HTMLElement>(".task-dialog__queue-hint");
    expect(hint?.dataset.queueHint).toBe("leave");
    expect(hint?.textContent).toBe(wait());
    expect(hint?.textContent).not.toContain(leave());
    expect(narrow.view.container.querySelector(".queue-hint__link")).toBeNull();
    narrow.view.unmount();

    const otherAccount: Account = {
      id: "u2",
      display_name: "Grace",
      is_admin: false,
      role: "member",
    };
    const other = renderThread(messages, {
      task: claimedTask,
      account: otherAccount,
      bots: [runBot],
      computers: [hostedComputer(), localComputer()],
      onOpenBotComputerSettings: vi.fn(),
      onOpenComputers: vi.fn(),
    });
    await settle();
    await vi.advanceTimersByTimeAsync(5000);
    flush();
    const otherHint = other.view.container.querySelector<HTMLElement>(".task-dialog__queue-hint");
    expect(otherHint?.dataset.queueHint).toBe("leave");
    expect(otherHint?.textContent).toBe(wait());
    expect(otherHint?.textContent).not.toContain(leave());
    expect(other.view.container.querySelector(".queue-hint__link")).toBeNull();
  });

  it("cancels its queue timer when the thread unmounts", async () => {
    vi.useFakeTimers();
    const { view } = renderThread(messages, {
      task: claimedTask,
      bots: [runBot],
      computers: [hostedComputer()],
    });
    await settle();
    expect(vi.getTimerCount()).toBeGreaterThan(0);
    view.unmount();
    expect(vi.getTimerCount()).toBe(0);
  });

  it("explains a queue-exhausted Bot failure in Chinese", async () => {
    setLocale("zh-CN");
    const QUEUE_BUSY = "the Hosted Computer is busy and could not start right now";
    const failed: Message = {
      id: "m-bot",
      chat: "g1",
      author: { kind: "bot", id: "b1" },
      acting: "u1",
      text: QUEUE_BUSY,
      file: null,
      at: "2026-01-01T09:00:00.000Z",
      seq: "2",
      run: "r1",
    };
    const { view } = renderThread([message("m1", "The task"), failed]);
    await waitFor(() =>
      expect(view.container.querySelector('[data-message="m-bot"]')).toBeTruthy(),
    );
    const displayed = view.container.querySelector('[data-message="m-bot"] .task-dialog__markdown');
    expect(displayed?.textContent).toBe("托管电脑正忙，暂时无法启动。");
    expect(view.container.textContent).not.toContain(QUEUE_BUSY);
  });

  it("reopens a cached Task Thread at once and merges its silent refresh", async () => {
    const cache = createThreadCache();
    const taskA: TaskView = { ...task, task: "ta", root_message: "m1", thread: "m1" };
    const taskB: TaskView = { ...task, task: "tb", root_message: "m9", thread: "m9" };
    let threadMessages = [message("m1", "The task"), message("m2", "Follow up", "u2")];
    let holdNextA = false;
    const hold = { release: null as (() => void) | null };
    const command = vi.fn(async (name: string, args?: Record<string, unknown>) => {
      if (name === "conversation_read") {
        if (args?.thread === "m1") {
          if (holdNextA) {
            holdNextA = false;
            await new Promise<void>((resolve) => {
              hold.release = resolve;
            });
          }
          return { messages: threadMessages, has_more: false };
        }
        if (args?.thread === "m9") {
          return { messages: [message("m9", "Other task")], has_more: false };
        }
      }
      if (name === "approval_list" || name === "question_list") return [];
      return {};
    });
    const commands = { command } as unknown as Commands;
    const [current, setCurrent] = createSignal(taskA);
    const view = render(() => (
      <Show when={current()} keyed>
        {(shown) => (
          <TaskThread
            kind="group"
            containerId="g1"
            task={shown}
            threadCache={cache}
            account={account}
            users={[]}
            bots={[]}
            computers={[]}
            deletedBots={[]}
            files={{}}
            credentials={[]}
            vaultEntries={[]}
            commands={commands}
            events={() => 0}
            pageEvents={0}
            soloLocal
            soloOwner
            archived={false}
            canPost
            tasks={[]}
            titles={{}}
            tasksError={null}
            onRetryTasks={() => {}}
            refreshKey={0}
            onVaultChanged={() => {}}
            onOpenBotChat={() => {}}
            onOpenPage={() => {}}
            onOpenTask={() => {}}
            onChanged={() => {}}
          />
        )}
      </Show>
    ));
    await waitFor(() =>
      expect(view.container.querySelector('[data-message="m2"]')?.textContent).toContain(
        "Follow up",
      ),
    );
    await waitFor(() =>
      expect(cache.getThread("g1", "m1")?.messages.map((entry) => entry.id)).toEqual(["m1", "m2"]),
    );

    flush(() => setCurrent(taskB));
    await waitFor(() =>
      expect(view.container.querySelector('[data-message="m9"]')?.textContent).toContain(
        "Other task",
      ),
    );
    await waitFor(() =>
      expect(cache.getThread("g1", "m9")?.messages.map((entry) => entry.id)).toEqual(["m9"]),
    );

    holdNextA = true;
    flush(() => setCurrent(taskA));
    expect(view.container.textContent).toContain("Follow up");
    expect(view.queryByText("Loading…")).toBeNull();
    const row = view.container.querySelector<HTMLElement>('[data-message="m2"]');
    if (!row) throw new Error("no cached Task Thread row");

    threadMessages = [...threadMessages, message("m3", "Fresh reply", "u2")];
    await waitFor(() => expect(hold.release).not.toBeNull());
    hold.release?.();
    await waitFor(() =>
      expect(view.container.querySelector('[data-message="m3"]')?.textContent).toContain(
        "Fresh reply",
      ),
    );
    expect(view.container.querySelector('[data-message="m2"]')).toBe(row);
    expect(view.queryByText("Loading…")).toBeNull();
  });

  it("focuses a cached Thread's focus Message when the hot refresh brings it in", async () => {
    const cache = createThreadCache();
    cache.saveThread("g1", "m1", {
      messages: [message("m1", "The task")],
      hasEarlierMessages: false,
      olderCursor: null,
    });
    const readHold = { release: null as (() => void) | null };
    const readGate = new Promise<void>((resolve) => {
      readHold.release = resolve;
    });
    const commands = {
      command: vi.fn(async (name: string) => {
        if (name === "conversation_read") {
          await readGate;
          return {
            messages: [message("m1", "The task"), message("m2", "Late follow-up", "u2")],
            has_more: false,
          };
        }
        if (name === "approval_list" || name === "question_list") return [];
        return {};
      }),
    } as unknown as Commands;
    const view = render(() => (
      <TaskThread
        kind="group"
        containerId="g1"
        task={task}
        threadCache={cache}
        focusMessage="m2"
        scrollContainer={() => document.body}
        account={account}
        users={[]}
        bots={[]}
        computers={[]}
        deletedBots={[]}
        files={{}}
        credentials={[]}
        vaultEntries={[]}
        commands={commands}
        events={() => 0}
        pageEvents={0}
        soloLocal
        soloOwner
        archived={false}
        canPost
        tasks={[]}
        titles={{}}
        tasksError={null}
        onRetryTasks={() => {}}
        refreshKey={0}
        onVaultChanged={() => {}}
        onOpenBotChat={() => {}}
        onOpenPage={() => {}}
        onOpenTask={() => {}}
        onChanged={() => {}}
      />
    ));
    await waitFor(() => expect(view.container.querySelector('[data-message="m1"]')).toBeTruthy());
    // Let the mount-time focus check run while the hot refresh is still held;
    // only the tracked log change can schedule another check for m2.
    await Promise.resolve();
    await Promise.resolve();
    expect(view.container.querySelector('[data-message="m2"]')).toBeNull();
    expect(document.activeElement?.getAttribute("data-message")).not.toBe("m2");
    readHold.release?.();
    await waitFor(() => expect(view.container.querySelector('[data-message="m2"]')).toBeTruthy());
    await waitFor(() => expect(document.activeElement?.getAttribute("data-message")).toBe("m2"));
  });

  it("evicts a cached Task Thread when access is lost", async () => {
    const cache = createThreadCache();
    cache.saveThread("g1", "m1", {
      messages: [message("m1", "Cached task")],
      hasEarlierMessages: false,
      olderCursor: null,
    });
    const commands = {
      command: vi.fn(async (name: string) => {
        if (name === "conversation_read") {
          throw new ProtocolError("forbidden", "no access");
        }
        if (name === "approval_list" || name === "question_list") return [];
        return {};
      }),
    } as unknown as Commands;
    const view = render(() => (
      <TaskThread
        kind="group"
        containerId="g1"
        task={task}
        threadCache={cache}
        account={account}
        users={[]}
        bots={[]}
        computers={[]}
        deletedBots={[]}
        files={{}}
        credentials={[]}
        vaultEntries={[]}
        commands={commands}
        events={() => 0}
        pageEvents={0}
        soloLocal
        soloOwner
        archived={false}
        canPost
        tasks={[]}
        titles={{}}
        tasksError={null}
        onRetryTasks={() => {}}
        refreshKey={0}
        onVaultChanged={() => {}}
        onOpenBotChat={() => {}}
        onOpenPage={() => {}}
        onOpenTask={() => {}}
        onChanged={() => {}}
      />
    ));
    expect(view.container.textContent).toContain("Cached task");
    await waitFor(() => expect(cache.getThread("g1", "m1")).toBeUndefined());
    await waitFor(() => expect(view.container.querySelector('[data-message="m1"]')).toBeNull());
    expect(view.getByRole("button", { name: "Try again" })).toBeTruthy();
  });

  it("evicts a cached Task Thread when access is lost after switching to another Task", async () => {
    const cache = createThreadCache();
    cache.saveThread("g1", "m1", {
      messages: [message("m1", "Cached task A")],
      hasEarlierMessages: false,
      olderCursor: null,
    });
    const taskA: TaskView = { ...task, task: "task-a", root_message: "m1", thread: "m1" };
    const taskB: TaskView = { ...task, task: "task-b", root_message: "m9", thread: "m9" };
    let rejectReadA!: (reason: unknown) => void;
    const commands = {
      command: vi.fn((name: string, args?: Record<string, unknown>) => {
        if (name === "conversation_read") {
          if (args?.thread === "m1") {
            return new Promise((_, reject) => {
              rejectReadA = reject;
            });
          }
          return Promise.resolve({ messages: [message("m9", "Task B")], has_more: false });
        }
        if (name === "approval_list" || name === "question_list") return Promise.resolve([]);
        return Promise.resolve({});
      }),
    } as unknown as Commands;
    const [current, setCurrent] = createSignal(taskA);
    const view = render(() => (
      <TaskThread
        kind="group"
        containerId="g1"
        task={current()}
        threadCache={cache}
        account={account}
        users={[]}
        bots={[]}
        computers={[]}
        deletedBots={[]}
        files={{}}
        credentials={[]}
        vaultEntries={[]}
        commands={commands}
        events={() => 0}
        pageEvents={0}
        soloLocal
        soloOwner
        archived={false}
        canPost
        tasks={[]}
        titles={{}}
        tasksError={null}
        onRetryTasks={() => {}}
        refreshKey={0}
        onVaultChanged={() => {}}
        onOpenBotChat={() => {}}
        onOpenPage={() => {}}
        onOpenTask={() => {}}
        onChanged={() => {}}
      />
    ));
    await waitFor(() => expect(rejectReadA).toBeTypeOf("function"));

    // Switch to Task B before Task A's read rejects with 404.
    flush(() => setCurrent(taskB));
    await waitFor(() =>
      expect(view.container.querySelector('[data-message="m9"]')?.textContent).toContain("Task B"),
    );

    rejectReadA(new ProtocolError("not_found", "task gone"));
    await waitFor(() => expect(cache.getThread("g1", "m1")).toBeUndefined());
    expect(view.container.querySelector('[data-message="m9"]')?.textContent).toContain("Task B");
  });

  it("shows a credential card to a non-owner member with its Bot picture and keeps the dialog open with an inline error on failure", async () => {
    let fail = true;
    const command = vi.fn(async (name: string, args?: Record<string, unknown>) => {
      if (name === "conversation_read") return { messages, has_more: false };
      if (name === "approval_list") return [];
      if (name === "question_list") return [];
      if (name === "vault_submit" || name === "vault_submit_scoped") {
        if (fail) throw new ProtocolError("conflict", "entry changed");
        return { request: args?.request, entry: "e1", run: "r1", user: "u1" };
      }
      return {};
    });
    const onVaultChanged = vi.fn();
    const onChanged = vi.fn();
    const request: VaultRequest = {
      request: "v1",
      run: "r1",
      chat: "g1",
      thread: "m1",
      bot: "b1",
      kind: "secret",
      name: "deploy-token",
      label: "Deploy token",
      purpose: "Deploy the site.",
      saved: false,
      declined: false,
    };
    const other: Account = {
      id: "u2",
      display_name: "Linus",
      is_admin: false,
      role: "member",
    };
    const { view } = renderThread(messages, {
      account: other,
      credentials: [request],
      bots: [
        {
          id: "b1",
          name: "Scout",
          picture: { engine: "vermilion" },
        } as unknown as Bot,
      ],
      commands: { command } as unknown as Commands,
      onVaultChanged,
      onChanged,
    });
    const open = await waitFor(() => {
      const found = view.container.querySelector<HTMLButtonElement>(
        'button[aria-label="Open Deploy token"]',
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
    if (!input) throw new Error("no value input");
    const submit = () => {
      const found = [...dialog.querySelectorAll<HTMLButtonElement>("button")].find(
        (candidate) => candidate.textContent?.trim() === "Save and provide",
      );
      if (!found) throw new Error("no submit button");
      return found;
    };
    flush(() => fireEvent.input(input, { target: { value: "draft-secret" } }));
    flush(() => fireEvent.click(submit()));
    await waitFor(() =>
      expect(dialog.querySelector('[class~="credential__submit-error"]')).toBeTruthy(),
    );
    expect(input.value).toBe("draft-secret");
    expect(dialog.isConnected).toBe(true);
    expect(dialog.querySelector('[class~="credential__submit-error"]')?.textContent).toBe(
      "This item changed before your request finished. Refresh and try again.",
    );
    expect(onVaultChanged).not.toHaveBeenCalled();
    fail = false;
    flush(() => fireEvent.click(submit()));
    await waitFor(() => expect(document.querySelector('[class~="credential-dialog"]')).toBeNull());
    expect(onVaultChanged).toHaveBeenCalledTimes(1);
    expect(onChanged).toHaveBeenCalledTimes(1);
  });
});

describe("TaskThread queued concurrency", () => {
  it("explains a queued Run waiting for the Bot's parallel slot", async () => {
    const { view } = renderThread(messages, {
      task: claimedTask,
      bots: [runBot],
      runShow: {
        id: "r1",
        chat: "g1",
        bot: "b1",
        acting: "u1",
        command: "c1",
        origin: "board_task",
        quiet: false,
        message: "m1",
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
      },
    });
    await waitFor(() =>
      expect(view.container.querySelector("[data-queued-concurrency]")?.textContent).toContain(
        "Waiting for Scout to free a parallel slot",
      ),
    );
  });
});

describe("TaskThread Task Status focus and live cards", () => {
  it("focuses a control wait card and switches to a non-first approval", async () => {
    const control = renderThread(messages, {
      task: claimedTask,
      runShow: {
        waiting: {
          run: "r1",
          reason: "control_request",
          text: "Sign in to the bank",
          request: "ctrl-1",
        },
      },
      focusWait: { id: "ctrl-1", kind: "control" },
    });
    await waitFor(() =>
      expect(document.activeElement?.getAttribute("data-wait-card")).toBe("ctrl-1"),
    );
    control.view.unmount();
    cleanup();

    const approvals = renderThread(messages, {
      task: claimedTask,
      approvals: [approvalFixture("a1"), approvalFixture("a2")],
      focusWait: { id: "a2", kind: "approval" },
    });
    await waitFor(() => expect(document.activeElement?.getAttribute("data-wait-card")).toBe("a2"));
    approvals.view.unmount();
  });

  it("sanitizes live detail state reasons and follows the live activity signal", async () => {
    const TASK_ID = "0190a5b0-0000-7000-8000-000000000201";
    const GROUP_ID = "0190a5b0-0000-7000-8000-000000000202";
    const THREAD_ID = "0190a5b0-0000-7000-8000-000000000203";
    const detailMessage: Message = {
      ...message("m-card", ""),
      card: {
        kind: "task_detail",
        input: {
          task: TASK_ID,
          group: GROUP_ID,
          thread: THREAD_ID,
          state: "in_progress",
          completed: [{ text: "One" }, { text: "Two" }],
          next_steps: [],
        },
      },
    };
    const longReason = `bad\u2028${"x".repeat(120)}`;
    const failed = renderThread([message("m1", "The task"), detailMessage], {
      task: {
        ...task,
        task: TASK_ID,
        group: GROUP_ID,
        thread: THREAD_ID,
        root_message: THREAD_ID,
        state: "failed",
        state_reason: longReason,
      },
    });
    const failureText = await waitFor(() => failed.view.getByText(/^bad/));
    const text = failureText.textContent ?? "";
    expect(text).not.toContain("\u2028");
    expect(Array.from(text).length).toBeLessThanOrEqual(80);
    expect(text.startsWith("bad")).toBe(true);
    failed.view.unmount();
    cleanup();

    const running = renderThread([message("m1", "The task"), detailMessage], {
      task: {
        ...task,
        task: TASK_ID,
        group: GROUP_ID,
        thread: THREAD_ID,
        root_message: THREAD_ID,
        state: "in_progress",
      },
      liveActivity: "running",
    });
    await waitFor(() =>
      expect(
        running.view.getByRole("heading", {
          level: 2,
          name: t("taskStatus.state.working"),
        }),
      ).toBeTruthy(),
    );
    running.view.unmount();
  });

  it("routes single-group and cross-group list footers to the matching target", async () => {
    const GROUP_A = "0190a5b0-0000-7000-8000-000000000211";
    const GROUP_B = "0190a5b0-0000-7000-8000-000000000212";
    const THREAD_A = "0190a5b0-0000-7000-8000-000000000213";
    const THREAD_B = "0190a5b0-0000-7000-8000-000000000214";
    const group = {
      id: GROUP_A,
      name: "Launch",
      owner: "u1",
      created: "2026-01-01T00:00:00.000Z",
      members: [],
      status: "idle",
      active_runs: [],
    } as unknown as Group;
    const listMessage = (items: unknown[], hydrationItems: unknown[]): Message =>
      ({
        ...message("m-list", ""),
        card: {
          kind: "task_list",
          input: { title: "Plan", items, preserve_order: true, total_count: 5 },
        },
        task_status: {
          hidden: false,
          items: hydrationItems,
        },
      }) as Message;
    const threadEntry = (group: string, thread: string, title: string, groupName: string) => ({
      kind: "thread",
      group,
      thread,
      title,
      group_name: groupName,
      group_bot_count: 1,
      activity: "idle",
    });
    const onOpenGroupBoard = vi.fn();
    const onOpenAllTasks = vi.fn();
    const onOpenAction = vi.fn();
    const single = renderThread(
      [
        message("m1", "The task"),
        listMessage(
          [
            { kind: "thread", group: GROUP_A, thread: THREAD_A, title: "One" },
            { kind: "thread", group: GROUP_A, thread: THREAD_B, title: "Two" },
          ],
          [
            threadEntry(GROUP_A, THREAD_A, "One", "Launch"),
            threadEntry(GROUP_A, THREAD_B, "Two", "Launch"),
          ],
        ),
      ],
      { groups: [group], onOpenGroupBoard, onOpenAllTasks, onOpenAction },
    );
    const singleFooter = await waitFor(() =>
      single.view.getByRole("button", {
        name: t("taskStatus.footer.viewGroupBoard", { group: "Launch" }),
      }),
    );
    flush(() => fireEvent.click(singleFooter));
    await waitFor(() => expect(onOpenGroupBoard).toHaveBeenCalledWith(GROUP_A));
    expect(onOpenAllTasks).not.toHaveBeenCalled();
    expect(onOpenAction).not.toHaveBeenCalled();
    single.view.unmount();
    cleanup();

    const cross = renderThread(
      [
        message("m1", "The task"),
        listMessage(
          [
            { kind: "thread", group: GROUP_A, thread: THREAD_A, title: "One" },
            { kind: "thread", group: GROUP_B, thread: THREAD_B, title: "Two" },
          ],
          [
            threadEntry(GROUP_A, THREAD_A, "One", "Launch"),
            threadEntry(GROUP_B, THREAD_B, "Two", "Design"),
          ],
        ),
      ],
      { groups: [group], onOpenGroupBoard, onOpenAllTasks, onOpenAction },
    );
    const crossFooter = await waitFor(() =>
      cross.view.getByRole("button", { name: t("taskStatus.footer.viewAllTasks") }),
    );
    flush(() => fireEvent.click(crossFooter));
    await waitFor(() => expect(onOpenAllTasks).toHaveBeenCalledTimes(1));
    cross.view.unmount();
  });
});
