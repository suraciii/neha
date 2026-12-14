import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type {
  Account,
  BoardView as Board,
  CommandResultMap,
  Commands,
  TaskView,
} from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import BoardThread from "./BoardThread";
import BoardView from "./BoardView";

type Session = CommandResultMap["process_session_list"]["sessions"][number];

const account = { id: "u1", display_name: "Ada", is_admin: false, role: "owner" } as Account;

function boardFixture(): Board {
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

function taskFixture(): TaskView {
  // A settled Task keeps its Thread bar to the state and the pill: the test is
  // about the top bar, not the task's own actions.
  return {
    task: "t1",
    group: "board1",
    root_message: "m1",
    thread: "m1",
    owner: "u1",
    assignee: null,
    tags: [],
    needs: [],
    state: "canceled",
    active_run: null,
    claimed_by: null,
    created: "2026-01-01T09:00:00.000Z",
    changed_seq: "m1",
  };
}

function session(overrides: Partial<Session> = {}): Session {
  return {
    session_id: "s1",
    computer: "p1",
    bot: "b1",
    status: "running",
    started_at: new Date(Date.now() - 2 * 60_000).toISOString(),
    can_inspect: true,
    can_stop: true,
    label: "Test suite",
    command: "bun test",
    cwd: "/workspace/neha/ui",
    pty: true,
    ...overrides,
  };
}

// A transport that answers the Board reads this surface performs and records
// the process reads, so the test can prove which container each header names.
function commandsFor(sessions: () => Session[], onList?: (args: unknown) => void) {
  const command = vi.fn(async (name: string, args?: Record<string, unknown>) => {
    switch (name) {
      case "board_show":
        return boardFixture();
      case "task_list":
      case "group_threads_list":
      case "file_list":
      case "conversation_read":
      case "approval_list":
      case "question_list":
        return [];
      case "process_session_list":
        onList?.(args);
        return { sessions: sessions() };
      case "process_session_stop":
        return { session_id: args?.session_id, stopped: true };
      default:
        throw new Error(`unexpected command ${name}`);
    }
  });
  return { command } as unknown as Commands;
}

function view(commands: Commands) {
  const board = boardFixture();
  return render(() => (
    <BoardView
      boardId={board.board}
      taskId={null}
      onOpenTask={vi.fn()}
      onCloseTask={vi.fn()}
      focus={null}
      account={account}
      boards={[board]}
      users={[]}
      bots={[]}
      computers={[]}
      credentials={[]}
      vaultEntries={[]}
      onVaultChanged={vi.fn()}
      onOpenBotChat={vi.fn()}
      commands={commands}
      events={() => 0}
      openings={0}
      pageEvents={0}
      notificationMuted={() => false}
      notificationBusy={() => false}
      onNotificationMute={async () => true}
      refreshBoards={async () => true}
      onBack={vi.fn()}
    />
  ));
}

function thread(commands: Commands) {
  const board = boardFixture();
  const task = taskFixture();
  return render(() => (
    <BoardThread
      board={board}
      boards={[board]}
      task={task}
      title="Test the board"
      account={account}
      users={[]}
      bots={[]}
      computers={[]}
      files={{}}
      credentials={[]}
      vaultEntries={[]}
      onVaultChanged={vi.fn()}
      onOpenBotChat={vi.fn()}
      tasks={[task]}
      titles={{}}
      commands={commands}
      events={() => 0}
      pageEvents={0}
      onClose={vi.fn()}
      onTaskChanged={vi.fn()}
    />
  ));
}

afterEach(() => {
  cleanup();
  flush(() => setLocale("en-US"));
});

describe("Board background processes", () => {
  it("counts only the Board's running processes and stops one in the pill", async () => {
    const sessions = [
      session(),
      session({ session_id: "s2", label: "Build", status: "exited", exit_code: 0 }),
    ];
    const listed: unknown[] = [];
    const commands = commandsFor(
      () => sessions,
      (args) => listed.push(args),
    );
    const screen = view(commands);

    await waitFor(() => expect(screen.container.querySelector(".chat__processes")).not.toBeNull());
    expect(screen.container.querySelector(".chat__processes-count")?.textContent).toBe("1");
    // The Board bar names the Board container and no Thread.
    expect(listed).toContainEqual({ chat: "board1" });

    fireEvent.click(screen.container.querySelector<HTMLButtonElement>(".chat__processes")!);
    const panel = await waitFor(() => {
      const found = document.querySelector<HTMLElement>(".chat__processes-panel");
      if (!found) throw new Error("the process panel did not open");
      return found;
    });
    expect(panel.querySelectorAll(".process-row")).toHaveLength(1);
    fireEvent.click(panel.querySelector<HTMLButtonElement>(".process-stop")!);
    await waitFor(() =>
      expect(commands.command).toHaveBeenCalledWith("process_session_stop", {
        computer: "p1",
        session_id: "s1",
      }),
    );
  });

  it("keeps the Board bar quiet when every process ended", async () => {
    const commands = commandsFor(() => [session({ status: "exited", exit_code: 2 })]);
    const screen = view(commands);
    await waitFor(() =>
      expect(commands.command).toHaveBeenCalledWith("process_session_list", { chat: "board1" }),
    );
    expect(screen.container.querySelector(".chat__processes")).toBeNull();
  });

  it("names the Board's container and the Task Thread in a Board Thread bar", async () => {
    const commands = commandsFor(() => [session()]);
    const screen = thread(commands);

    await waitFor(() =>
      expect(screen.container.querySelector(".board-thread .chat__processes")).not.toBeNull(),
    );
    // A Task Thread's processes carry the Board container and its own Thread.
    expect(commands.command).toHaveBeenCalledWith("process_session_list", {
      chat: "board1",
      thread: "m1",
    });
    expect(screen.container.querySelector(".chat__processes-count")?.textContent).toBe("1");
  });
});
