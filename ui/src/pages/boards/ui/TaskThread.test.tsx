import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Account, Bot, Commands, Computer, Message, TaskView } from "@/shared/api";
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

function threadCommands(list: Message[] = messages): Commands {
  const command = vi.fn(async (name: string) => {
    if (name === "conversation_read") return { messages: list, has_more: false };
    if (name === "approval_list" || name === "question_list") return [];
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
  task?: TaskView;
  account?: Account;
  bots?: Bot[];
  computers?: Computer[];
  onOpenBotComputerSettings?: (botId: string) => void;
  onOpenComputers?: () => void;
}

function renderThread(list: Message[] = messages, options: ThreadOptions = {}) {
  const commands = threadCommands(list);
  const command = commands.command as unknown as ReturnType<typeof vi.fn>;
  const view = render(() => (
    <TaskThread
      kind="group"
      containerId="g1"
      task={options.task ?? task}
      account={options.account ?? account}
      users={[]}
      bots={options.bots ?? []}
      computers={options.computers ?? []}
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
      onOpenBotComputerSettings={options.onOpenBotComputerSettings}
      onOpenComputers={options.onOpenComputers}
      onOpenPage={() => {}}
      onOpenTask={() => {}}
      onChanged={() => {}}
    />
  ));
  return { view, commands, command };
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
});
