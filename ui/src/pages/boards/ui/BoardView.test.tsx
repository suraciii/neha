import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import type {
  Account,
  BoardView as Board,
  Commands,
  TaskView,
  ThreadSummary,
  User,
} from "@/shared/api";
import { setLocale, t } from "@/shared/i18n";
import type { BoardFocusRequest, TaskOpenOptions } from "@/shared/lib/domain";
import { element, useView } from "@/test/view";
import BoardView from "./BoardView";

useView();

const account = { id: "u1", display_name: "Ada", is_admin: true, role: "owner" } as Account;
const reader = { id: "u2", display_name: "Grace", is_admin: false, role: "member" } as Account;

const board: Board = {
  board: "board1",
  owner: "u1",
  name: "Launch Board",
  claimants: [],
  tags: [],
  created: "2026-01-01T00:00:00.000Z",
  standalone: true,
  members: [{ member: { kind: "user", id: "u1" }, role: "manage" }],
  archived: false,
};

function taskFixture(id: string, root: string, tags: string[]): TaskView {
  return {
    task: id,
    group: "board1",
    root_message: root,
    thread: root,
    owner: "u1",
    assignee: null,
    tags,
    needs: [],
    state: "ready",
    active_run: null,
    claimed_by: null,
    created: "2026-01-01T09:00:00.000Z",
    changed_seq: root,
  };
}

function threadFixture(id: string, preview: string): ThreadSummary {
  return {
    thread: {
      id,
      chat: "board1",
      author: { kind: "user", id: "u1" },
      preview,
      created: "2026-01-01T09:00:00.000Z",
      created_seq: id,
      reply_count: 0,
      latest: null,
      participants: [{ kind: "user", id: "u1" }],
      last_activity: "2026-01-01T09:00:00.000Z",
      last_activity_seq: id,
    },
    status: "idle",
  };
}

function renderBoard(
  soloLocal?: boolean,
  viewer: Account = reader,
  options: {
    board?: Board;
    tasks?: TaskView[];
    archivedTasks?: TaskView[];
    threads?: ThreadSummary[];
    archivedThreads?: ThreadSummary[];
    taskShow?: (task: string) => TaskView | null;
    onOpenTask?: (task: TaskView, options?: TaskOpenOptions) => void;
    focus?: BoardFocusRequest | null;
    onClearBoardFocus?: () => void;
  } = {},
) {
  const shownBoard = options.board ?? board;
  const command = vi.fn(async (name: string, args?: unknown) => {
    switch (name) {
      case "board_show":
        return shownBoard;
      case "task_list":
        if ((args as { archived?: string } | undefined)?.archived === "only") {
          return options.archivedTasks ?? [];
        }
        return options.tasks ?? [];
      case "task_show":
        return (
          options.taskShow?.(String((args as { task?: unknown } | undefined)?.task ?? "")) ?? null
        );
      case "group_threads_list":
        if ((args as { archived?: string } | undefined)?.archived === "only") {
          return options.archivedThreads ?? [];
        }
        return options.threads ?? [];
      case "conversation_read":
        return { messages: [], has_more: false };
      case "file_list":
      case "approval_list":
      case "question_list":
        return [];
      default:
        return null;
    }
  });
  const view = render(() => (
    <BoardView
      boardId="board1"
      focus={options.focus ?? null}
      account={viewer}
      soloLocal={soloLocal}
      boards={[shownBoard]}
      users={[
        { ...account, authenticator: false } as User,
        { ...reader, authenticator: false } as User,
      ]}
      bots={[]}
      computers={[]}
      commands={{ command } as unknown as Commands}
      events={() => 0}
      openings={0}
      pageEvents={0}
      notificationMuted={() => false}
      notificationBusy={() => false}
      onNotificationMute={async () => true}
      refreshBoards={async () => true}
      onBack={() => {}}
      onNavigate={() => {}}
      onOpenBoard={() => {}}
      onClearBoardFocus={options.onClearBoardFocus}
      onOpenTask={options.onOpenTask ?? (() => {})}
    />
  ));
  return { view, command };
}

async function openInfo(view: ReturnType<typeof renderBoard>["view"]): Promise<string> {
  await waitFor(() => expect(element(view, ".board-view__actions")).toBeTruthy());
  flush(() =>
    fireEvent.click(element<HTMLButtonElement>(view, `button[aria-label="${t("boards.info")}"]`)),
  );
  await waitFor(() => expect(document.querySelector(".board-view__info-line")).toBeTruthy());
  return document.querySelector(".board-view__info-line")?.textContent ?? "";
}

describe("BoardView solo Local copy", () => {
  it("omits the owner name from the Board info line in a personal Local Deployment", async () => {
    const solo = renderBoard(true);
    const line = await openInfo(solo.view);
    expect(line).toContain("Created");
    expect(line).not.toContain("Ada");
    solo.view.unmount();

    // A Hosted or multi-member Local Space keeps naming the Board's owner.
    const shared = renderBoard();
    const sharedLine = await openInfo(shared.view);
    expect(sharedLine).toContain("Ada");
    expect(sharedLine).toContain("Created");
    shared.view.unmount();
  });
});

describe("BoardView Task card filter scope", () => {
  it("reports whether a Task is outside the Board's active filter", async () => {
    const opened: Array<{ task: TaskView; options?: TaskOpenOptions }> = [];
    const tasks = [taskFixture("t1", "m1", ["design"]), taskFixture("t2", "m2", ["build"])];
    const { view } = renderBoard(false, reader, {
      tasks,
      threads: [threadFixture("m1", "Design work"), threadFixture("m2", "Build work")],
      onOpenTask: (task, options) => opened.push({ task, options }),
    });
    await waitFor(() =>
      expect(view.container.querySelectorAll(".board-lanes__card")).toHaveLength(2),
    );

    // Without a filter, no Task is outside the visible set.
    flush(() => fireEvent.click(element(view, '[data-task="t1"]')));
    expect(opened).toHaveLength(1);
    expect(opened[0]?.options?.outsideFilter?.("t1")).toBe(false);
    expect(opened[0]?.options?.outsideFilter?.("t2")).toBe(false);

    // Narrow to the design tag: the other Task is now outside the filter.
    flush(() => fireEvent.click(element(view, ".board-lanes__filter-toggle")));
    await waitFor(() =>
      expect(view.container.querySelector(".board-lanes__filter-panel")).toBeTruthy(),
    );
    const design = [...view.container.querySelectorAll<HTMLButtonElement>(".chip")].find(
      (known) => known.textContent?.trim() === "design",
    );
    flush(() => fireEvent.click(design!));
    await waitFor(() =>
      expect(view.container.querySelectorAll(".board-lanes__card")).toHaveLength(1),
    );
    flush(() => fireEvent.click(element(view, '[data-task="t1"]')));
    expect(opened).toHaveLength(2);
    expect(opened[1]?.options?.outsideFilter?.("t1")).toBe(false);
    expect(opened[1]?.options?.outsideFilter?.("t2")).toBe(true);
    const filterToggle = element(view, ".board-lanes__filter-toggle");
    expect(filterToggle.getAttribute("aria-label")).toBe("Filtered");
    expect(filterToggle.getAttribute("aria-pressed")).toBe("true");
    expect(filterToggle.textContent).toContain("1");
    expect(view.container.querySelectorAll(".board-lanes__card")).toHaveLength(1);
  });
});

describe("BoardView failure preview titles", () => {
  it("localizes a failure Thread preview as the Task title and keeps ordinary previews", async () => {
    flush(() => setLocale("zh-CN"));
    const raw = "I could not answer: the Provider cut the reply at its output limit";
    const { view } = renderBoard(false, reader, {
      tasks: [taskFixture("t1", "m1", []), taskFixture("t2", "m2", [])],
      threads: [threadFixture("m1", raw), threadFixture("m2", "Design work")],
    });
    await waitFor(() => expect(view.getByText(t("chat.failure.truncated"))).toBeTruthy());
    expect(view.getByText("Design work")).toBeTruthy();
    const text = view.container.textContent ?? "";
    expect(text).toContain(t("chat.failure.truncated"));
    expect(text).not.toContain("Provider cut");
  });
});

describe("BoardView archived entry", () => {
  it("keeps archived Tasks reachable when the active list is empty", async () => {
    const archivedTask: TaskView = {
      ...taskFixture("archived-1", "m-archived", []),
      state: "completed",
      archived_at: "2026-01-02T00:00:00.000Z",
    };
    const { view } = renderBoard(false, account, {
      board: { ...board, has_archived_tasks: true },
      archivedTasks: [archivedTask],
    });
    const entry = await waitFor(() =>
      view.getByRole<HTMLButtonElement>("button", { name: "View archived" }),
    );
    flush(() => fireEvent.click(entry));
    await waitFor(() =>
      expect(view.container.querySelector('[data-archived-task="archived-1"]')).toBeTruthy(),
    );
  });

  it("opens an archived Task deep link through task_show and the archived list", async () => {
    const archivedTask: TaskView = {
      ...taskFixture("archived-1", "m-archived", []),
      state: "completed",
      archived_at: "2026-01-02T00:00:00.000Z",
    };
    const opened: TaskView[] = [];
    renderBoard(false, account, {
      board: { ...board, has_archived_tasks: true },
      tasks: [],
      archivedTasks: [archivedTask],
      taskShow: (task) => (task === "archived-1" ? archivedTask : null),
      focus: { request: 1, task: "archived-1" },
      onOpenTask: (task) => opened.push(task),
    });
    await waitFor(() => expect(opened).toHaveLength(1));
    expect(opened[0]?.task).toBe("archived-1");
    cleanup();

    const openedByThread: TaskView[] = [];
    renderBoard(false, account, {
      board: { ...board, has_archived_tasks: true },
      tasks: [],
      archivedTasks: [archivedTask],
      taskShow: () => null,
      focus: { request: 1, task: "m-archived" },
      onOpenTask: (task) => openedByThread.push(task),
    });
    await waitFor(() => expect(openedByThread).toHaveLength(1));
    expect(openedByThread[0]?.task).toBe("archived-1");
    cleanup();

    const openedByMessage: TaskView[] = [];
    renderBoard(false, account, {
      board: { ...board, has_archived_tasks: true },
      tasks: [],
      archivedTasks: [archivedTask],
      focus: { request: 1, message: "m-archived" },
      onOpenTask: (task) => openedByMessage.push(task),
    });
    await waitFor(() => expect(openedByMessage).toHaveLength(1));
    expect(openedByMessage[0]?.task).toBe("archived-1");
  });

  it("names an archived Task without an explicit title from its archived Thread preview", async () => {
    const archivedTask: TaskView = {
      ...taskFixture("archived-1", "m-archived", []),
      state: "completed",
      archived_at: "2026-01-02T00:00:00.000Z",
    };
    const { view, command } = renderBoard(false, account, {
      board: { ...board, has_archived_tasks: true },
      tasks: [],
      archivedTasks: [archivedTask],
      archivedThreads: [threadFixture("m-archived", "Archived preview")],
    });
    const entry = await waitFor(() =>
      view.getByRole<HTMLButtonElement>("button", { name: "View archived" }),
    );
    flush(() => fireEvent.click(entry));
    await waitFor(() =>
      expect(
        view.container.querySelector('[data-archived-task="archived-1"]')?.textContent,
      ).toContain("Archived preview"),
    );
    expect(command).toHaveBeenCalledWith("group_threads_list", {
      group: "board1",
      archived: "only",
      threads: ["m-archived"],
    });
  });

  it("keeps standalone archive focus at baseline and never steals an external focus", async () => {
    const archivedTask: TaskView = {
      ...taskFixture("archived-1", "m-archived", []),
      state: "completed",
      archived_at: "2026-01-02T00:00:00.000Z",
    };
    const { view } = renderBoard(false, account, {
      board: { ...board, has_archived_tasks: true },
      archivedTasks: [archivedTask],
    });
    const entry = await waitFor(() =>
      view.getByRole<HTMLButtonElement>("button", { name: "View archived" }),
    );
    const outside = document.createElement("button");
    outside.type = "button";
    outside.textContent = "Outside";
    document.body.append(outside);
    try {
      outside.focus();
      flush(() => fireEvent.click(entry));
      await waitFor(() =>
        expect(view.container.querySelector('[data-archived-task="archived-1"]')).toBeTruthy(),
      );
      expect(document.activeElement).toBe(outside);
      const back = view.getByRole<HTMLButtonElement>("button", { name: "Back to Tasks" });
      expect(document.activeElement).not.toBe(back);
      flush(() => fireEvent.click(back));
      await waitFor(() => expect(back.isConnected).toBe(false));
      expect(document.activeElement).toBe(outside);
    } finally {
      outside.remove();
    }
  });
});

describe("BoardView filter and reader information", () => {
  it("keeps the active filter summary above the Board's scrolling lanes", async () => {
    const tasks = [taskFixture("t1", "m1", ["design"]), taskFixture("t2", "m2", ["build"])];
    const { view } = renderBoard(false, reader, {
      tasks,
      threads: [threadFixture("m1", "Design work"), threadFixture("m2", "Build work")],
    });
    await waitFor(() =>
      expect(view.container.querySelectorAll(".board-lanes__card")).toHaveLength(2),
    );
    const body = element(view, ".board-view__body");
    expect(view.container.querySelector(".board-view__bar")).toBeNull();
    expect(view.container.querySelector("[data-board-new-task]")).toBeNull();

    flush(() => fireEvent.click(element(view, ".board-lanes__filter-toggle")));
    await waitFor(() =>
      expect(view.container.querySelector(".board-lanes__filter-panel")).toBeTruthy(),
    );
    const panel = view.container.querySelector(".board-lanes__filter-panel");
    const bar = element(view, ".board-view__bar");
    expect(body.contains(panel)).toBe(false);
    expect(bar.contains(panel)).toBe(true);
    const design = [...view.container.querySelectorAll<HTMLButtonElement>(".chip")].find(
      (known) => known.textContent?.trim() === "design",
    );
    flush(() => fireEvent.click(design!));
    await waitFor(() =>
      expect(view.container.querySelectorAll(".board-lanes__card")).toHaveLength(1),
    );

    // Folding the panel leaves a compact summary above the scroll port.
    flush(() => fireEvent.click(element(view, ".board-lanes__filter-toggle")));
    await waitFor(() =>
      expect(view.container.querySelector(".board-lanes__filter-panel")).toBeNull(),
    );
    const summary = view.container.querySelector<HTMLButtonElement>(".task-filter__open");
    expect(summary?.textContent).toContain("design");
    expect(summary?.textContent).toContain("1 shown");
    expect(body.contains(summary)).toBe(false);

    flush(() => fireEvent.click(summary!));
    await waitFor(() =>
      expect(view.container.querySelector(".board-lanes__filter-panel")).toBeTruthy(),
    );
    expect(body.contains(view.container.querySelector(".board-lanes__filter-panel"))).toBe(false);
    flush(() => fireEvent.click(element(view, ".board-lanes__clear")));
    await waitFor(() =>
      expect(view.container.querySelectorAll(".board-lanes__card")).toHaveLength(2),
    );
  });

  it("shows a reader the Board information when a share landing asks for sharing", async () => {
    const onClearBoardFocus = vi.fn();
    renderBoard(false, reader, {
      tasks: [taskFixture("t1", "m1", [])],
      threads: [threadFixture("m1", "Design work")],
      focus: { request: 1, openShare: true },
      onClearBoardFocus,
    });
    await waitFor(() => expect(document.querySelector(".board-view__info-line")).toBeTruthy());
    expect(onClearBoardFocus).toHaveBeenCalled();
    // No authorization sheet is offered to a reader; the dialog names the
    // Board and its owner instead.
    expect(document.querySelector(".board-settings")).toBeNull();
    expect(document.querySelector(".board-settings__grants")).toBeNull();
    expect(document.querySelector(".board-view__info-name")?.textContent).toBe("Launch Board");
    expect(
      document.querySelector(".board-view__info-icon use")?.getAttribute("href") ??
        document.querySelector(".board-view__info-icon use")?.getAttribute("xlink:href"),
    ).toContain("i-kanban");
    const line = document.querySelector(".board-view__info-line")?.textContent ?? "";
    expect(line).toContain("Ada");
    expect(line).toContain("Created");
  });

  it("reads only the Threads its Tasks reference instead of the Board directory", async () => {
    const { view, command } = renderBoard(false, reader, {
      tasks: [taskFixture("t1", "m1", []), taskFixture("t2", "m2", [])],
      threads: [threadFixture("m1", "Design work"), threadFixture("m2", "Build work")],
    });
    await waitFor(() =>
      expect(command).toHaveBeenCalledWith("group_threads_list", {
        group: "board1",
        threads: ["m1", "m2"],
      }),
    );
    await waitFor(() =>
      expect(view.container.querySelectorAll("button[data-task]")).toHaveLength(2),
    );
    expect(command).not.toHaveBeenCalledWith("group_threads_list", { group: "board1" });
  });
});
