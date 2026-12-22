import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Account, Commands, Message, TaskView } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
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

function renderThread(list: Message[] = messages) {
  const commands = threadCommands(list);
  const view = render(() => (
    <TaskThread
      kind="group"
      containerId="g1"
      task={task}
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
  return { view, commands };
}

beforeEach(() => {
  setLocale("en-US");
});

afterEach(() => {
  cleanup();
  document.body.replaceChildren();
  Reflect.deleteProperty(navigator, "clipboard");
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
