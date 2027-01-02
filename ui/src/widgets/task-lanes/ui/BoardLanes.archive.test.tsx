import { cleanup, fireEvent, render, waitFor, within } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import type { Account, BoardView, Commands, TaskView } from "@/shared/api";
import { noTaskFilter, type TaskPermissions, taskPermissions } from "@/shared/lib/domain";
import { stubScrollIntoView } from "@/test/browserEnv";
import BoardTaskLanes from "./BoardLanes";
import { cardsIn, Harness, task, titlesFor, useBoardLanesHooks } from "./BoardLanes.testkit";

useBoardLanesHooks();

describe("BoardTaskLanes archive controls", () => {
  const owner: Account = {
    id: "u1",
    display_name: "Ada",
    is_admin: false,
    role: "member",
  };
  const board: BoardView = {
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

  function commandSpy(
    handler: (name: string, args: Record<string, unknown>) => unknown = () => ({}),
  ) {
    const calls: Array<[string, Record<string, unknown>]> = [];
    const commands = {
      command: vi.fn(async (name: string, args: Record<string, unknown>) => {
        calls.push([name, args]);
        return handler(name, args);
      }),
    } as unknown as Commands;
    return { commands, calls };
  }

  function renderLanes(options: {
    tasks: TaskView[];
    commands?: Commands;
    archivedTasks?: TaskView[];
    archivedTasksLoaded?: boolean;
    onLoadArchived?: (force?: boolean) => void | Promise<void>;
    onArchiveCompleted?: () => Promise<void>;
    onTaskChanged?: (task: TaskView) => void;
  }) {
    const permissionsOf = (row: TaskView) =>
      taskPermissions({ kind: "board", board, task: row, account: owner });
    const onOpen = vi.fn();
    const onTaskChanged = options.onTaskChanged ?? vi.fn();
    const view = render(() => (
      <BoardTaskLanes
        tasks={options.tasks}
        archivedTasks={options.archivedTasks}
        archivedTasksLoaded={options.archivedTasksLoaded}
        onLoadArchived={options.onLoadArchived}
        onArchiveCompleted={options.onArchiveCompleted}
        onCreateTask={() => {}}
        titles={titlesFor([...options.tasks, ...(options.archivedTasks ?? [])])}
        bots={[]}
        filter={noTaskFilter()}
        onFilterChange={() => {}}
        onOpen={onOpen}
        account={owner}
        commands={options.commands}
        permissionsOf={permissionsOf}
        onTaskChanged={onTaskChanged}
      />
    ));
    return { view, onOpen, onTaskChanged };
  }

  it("collapses more than ten completed cards behind a light expand row", async () => {
    const rows = Array.from({ length: 12 }, (_, index) =>
      task(`done-${index}`, "completed", { changed_seq: String(index) }),
    );
    const { view } = renderLanes({ tasks: rows });
    await waitFor(() => expect(cardsIn(view.container, "done")).toHaveLength(10));
    const more = view.getByRole<HTMLButtonElement>("button", {
      name: "Show 2 more completed",
    });
    flush(() => fireEvent.click(more));
    expect(cardsIn(view.container, "done")).toHaveLength(12);
    expect(view.getByRole("button", { name: "Collapse completed" })).toBeTruthy();
  });

  it("archives all completed tasks after a confirmation when more than one exists", async () => {
    const rows = [task("one", "completed"), task("two", "completed"), task("open", "ready")];
    const { commands } = commandSpy();
    const onArchiveCompleted = vi.fn(async () => {});
    const { view } = renderLanes({ tasks: rows, commands, onArchiveCompleted });
    const archiveAll = await waitFor(() =>
      view.getByRole<HTMLButtonElement>("button", { name: "Archive all completed" }),
    );
    flush(() => fireEvent.click(archiveAll));
    await waitFor(() =>
      expect(
        [...document.querySelectorAll<HTMLButtonElement>("button")].filter(
          (button) => button.textContent?.trim() === "Archive all completed",
        ).length,
      ).toBeGreaterThan(1),
    );
    expect(onArchiveCompleted).not.toHaveBeenCalled();
    const confirm = [...document.querySelectorAll<HTMLButtonElement>("button")]
      .filter((button) => button.textContent?.trim() === "Archive all completed")
      .at(-1);
    if (!confirm) throw new Error("no archive confirmation");
    flush(() => fireEvent.click(confirm));
    await waitFor(() => expect(onArchiveCompleted).toHaveBeenCalledTimes(1));
  });

  it("lazily loads archived tasks and restores one in place", async () => {
    const archived = task("old", "completed", {
      archived_at: "2026-01-02T00:00:00.000Z",
    });
    const { commands, calls } = commandSpy();
    const onLoadArchived = vi.fn();
    const onTaskChanged = vi.fn();
    const { view } = renderLanes({
      tasks: [],
      archivedTasks: [archived],
      archivedTasksLoaded: true,
      onLoadArchived,
      commands,
      onTaskChanged,
    });
    const entry = view.getByRole<HTMLButtonElement>("button", { name: "View archived" });
    expect(entry.textContent).not.toMatch(/\d/);
    flush(() => fireEvent.click(entry));
    await waitFor(() => expect(onLoadArchived).toHaveBeenCalledTimes(1));
    const row = await waitFor(() => {
      const found = view.container.querySelector<HTMLButtonElement>('[data-archived-task="old"]');
      if (!found) throw new Error("no archived task row");
      return found;
    });
    expect(row.textContent).toContain("Title old");
    expect(row.textContent).toContain("Completed");
    expect(row.textContent).toContain("Archived");
    const restore = view.getByRole<HTMLButtonElement>("button", { name: "Restore" });
    flush(() => fireEvent.click(restore));
    await waitFor(() =>
      expect(calls).toContainEqual(["task_archive", { task: "old", archived: false }]),
    );
    expect(onTaskChanged).toHaveBeenCalled();
  });

  it("shows archived loading, empty, and retryable error states", async () => {
    const [loading, setLoading] = createSignal(true);
    const [loaded, setLoaded] = createSignal(false);
    const [error, setError] = createSignal<string | null>(null);
    const [archived, setArchived] = createSignal<TaskView[]>([]);
    const onLoadArchived = vi.fn(async (force?: boolean) => {
      if (!force) return;
      setError(null);
      setArchived([]);
      setLoaded(true);
      setLoading(false);
    });
    const view = render(() => (
      <Harness
        tasks={[]}
        groupReading
        archivedTasks={archived()}
        archivedTasksLoaded={loaded()}
        archivedTasksLoading={loading()}
        archivedTasksError={error()}
        onLoadArchived={onLoadArchived}
      />
    ));
    flush(() => fireEvent.click(view.getByRole("button", { name: "View archived" })));
    await waitFor(() => expect(view.getByText("Loading…")).toBeTruthy());
    flush(() => {
      setError("Could not load archived Tasks.");
      setLoading(false);
    });
    await waitFor(() => expect(view.getByText("Could not load archived Tasks.")).toBeTruthy());
    const retry = view.getByRole<HTMLButtonElement>("button", { name: "Try again" });
    retry.focus();
    flush(() => fireEvent.click(retry));
    await waitFor(() => expect(view.getByText("No archived Tasks yet.")).toBeTruthy());
    expect(onLoadArchived).toHaveBeenCalledWith(true);
    await waitFor(() =>
      expect(document.activeElement).toBe(view.getByRole("button", { name: "Back to Tasks" })),
    );
  });

  it("returns focus to the first archived row after retrying a failed read", async () => {
    const [loading, setLoading] = createSignal(false);
    const [loaded, setLoaded] = createSignal(false);
    const [error, setError] = createSignal<string | null>("Could not load archived Tasks.");
    const [archived, setArchived] = createSignal<TaskView[]>([]);
    const onLoadArchived = vi.fn(async (force?: boolean) => {
      if (!force) return;
      setError(null);
      setArchived([
        task("archived-a", "completed", {
          title: "Archive the old rollout plan",
          archived_at: "2026-12-30T12:34:00.000Z",
        }),
      ]);
      setLoaded(true);
      setLoading(false);
    });
    const view = render(() => (
      <Harness
        tasks={[]}
        groupReading
        archivedTasks={archived()}
        archivedTasksLoaded={loaded()}
        archivedTasksLoading={loading()}
        archivedTasksError={error()}
        onLoadArchived={onLoadArchived}
      />
    ));
    flush(() => fireEvent.click(view.getByRole("button", { name: "View archived" })));
    await waitFor(() => expect(view.getByText("Could not load archived Tasks.")).toBeTruthy());
    const retry = view.getByRole<HTMLButtonElement>("button", { name: "Try again" });
    retry.focus();
    flush(() => fireEvent.click(retry));
    await waitFor(() => expect(view.getByText("Archive the old rollout plan")).toBeTruthy());
    await waitFor(() =>
      expect(document.activeElement).toBe(
        view.container.querySelector('[data-archived-task="archived-a"]'),
      ),
    );
  });

  it("keeps focus in the archived list or Back after restoring a Task", async () => {
    const [archived, setArchived] = createSignal<TaskView[]>([
      task("archived-a", "completed", {
        title: "Archive the old rollout plan",
        archived_at: "2026-12-30T12:34:00.000Z",
      }),
      task("archived-b", "completed", {
        title: "Export feedback screenshots",
        archived_at: "2026-12-29T08:05:00.000Z",
      }),
    ]);
    const { commands } = commandSpy((name, args) => {
      if (name === "task_archive") {
        setArchived((rows) => rows.filter((row) => row.task !== args.task));
      }
      return {};
    });
    const view = render(() => (
      <Harness
        tasks={[]}
        archivedTasks={archived()}
        archivedTasksLoaded
        onLoadArchived={vi.fn(async () => {})}
        commands={commands}
        permissionsOf={() => ({ canUnarchive: true }) as TaskPermissions}
        account={owner}
        groupReading
      />
    ));
    flush(() => fireEvent.click(view.getByRole("button", { name: "View archived" })));
    await waitFor(() => expect(view.getAllByRole("button", { name: "Restore" })).toHaveLength(2));
    const restores = view.getAllByRole<HTMLButtonElement>("button", { name: "Restore" });
    restores[0]?.focus();
    flush(() => fireEvent.click(restores[0]!));
    await waitFor(() => expect(view.getAllByRole("button", { name: "Restore" })).toHaveLength(1));
    await waitFor(() =>
      expect(document.activeElement).toBe(
        view.container.querySelector('[data-archived-task="archived-b"]'),
      ),
    );
    const last = view.getByRole<HTMLButtonElement>("button", { name: "Restore" });
    last.focus();
    flush(() => fireEvent.click(last));
    await waitFor(() => expect(view.queryByRole("button", { name: "Restore" })).toBeNull());
    await waitFor(() =>
      expect(document.activeElement).toBe(view.getByRole("button", { name: "Back to Tasks" })),
    );
  });

  it("does not steal focus moved outside the board while restoring a Task", async () => {
    let releaseArchive: (() => void) | undefined;
    const commands = {
      command: vi.fn(
        () =>
          new Promise<void>((resolve) => {
            releaseArchive = resolve;
          }),
      ),
    } as unknown as Commands;
    const archived = task("archived-a", "completed", {
      title: "Archive the old rollout plan",
      archived_at: "2026-12-30T12:34:00.000Z",
    });
    const view = render(() => (
      <Harness
        tasks={[]}
        archivedTasks={[archived]}
        archivedTasksLoaded
        onLoadArchived={vi.fn(async () => {})}
        commands={commands}
        permissionsOf={() => ({ canUnarchive: true }) as TaskPermissions}
        account={owner}
        groupReading
      />
    ));
    const outside = document.createElement("button");
    outside.type = "button";
    outside.textContent = "Outside";
    document.body.append(outside);
    try {
      flush(() => fireEvent.click(view.getByRole("button", { name: "View archived" })));
      await waitFor(() => expect(view.getByRole("button", { name: "Restore" })).toBeTruthy());
      const scrollHost = view.container.querySelector<HTMLElement>("[data-test-scroll]");
      if (scrollHost) scrollHost.scrollTop = 120;
      const restore = view.getByRole<HTMLButtonElement>("button", { name: "Restore" });
      restore.focus();
      flush(() => fireEvent.click(restore));
      outside.focus();
      if (scrollHost) scrollHost.scrollTop = 0;
      releaseArchive?.();
      await waitFor(() => expect(commands.command).toHaveBeenCalledTimes(1));
      await new Promise((resolve) => setTimeout(resolve, 0));
      expect(document.activeElement).toBe(outside);
      expect(scrollHost?.scrollTop).toBe(0);
    } finally {
      outside.remove();
    }
  });

  it("keeps Back focused and leaves scroll at the top when a pending restore returns", async () => {
    let releaseArchive: (() => void) | undefined;
    const [archived, setArchived] = createSignal<TaskView[]>([
      task("archived-a", "completed", {
        title: "Archive the old rollout plan",
        archived_at: "2026-12-30T12:34:00.000Z",
      }),
      task("archived-b", "completed", {
        title: "Export feedback screenshots",
        archived_at: "2026-12-29T08:05:00.000Z",
      }),
    ]);
    const commands = {
      command: vi.fn(async () => {
        await new Promise<void>((resolve) => {
          releaseArchive = resolve;
        });
        setArchived((rows) => rows.slice(1));
        return {};
      }),
    } as unknown as Commands;
    const view = render(() => (
      <Harness
        tasks={[]}
        archivedTasks={archived()}
        archivedTasksLoaded
        onLoadArchived={vi.fn(async () => {})}
        commands={commands}
        permissionsOf={() => ({ canUnarchive: true }) as TaskPermissions}
        account={owner}
        groupReading
      />
    ));
    flush(() => fireEvent.click(view.getByRole("button", { name: "View archived" })));
    await waitFor(() => expect(view.getAllByRole("button", { name: "Restore" })).toHaveLength(2));
    const scrollHost = view.container.querySelector<HTMLElement>("[data-test-scroll]");
    if (scrollHost) scrollHost.scrollTop = 120;
    const restore = view.getAllByRole<HTMLButtonElement>("button", { name: "Restore" })[0]!;
    restore.focus();
    flush(() => fireEvent.click(restore));
    const back = view.getByRole<HTMLButtonElement>("button", { name: "Back to Tasks" });
    back.focus();
    if (scrollHost) scrollHost.scrollTop = 0;
    releaseArchive?.();
    await waitFor(() => expect(view.getAllByRole("button", { name: "Restore" })).toHaveLength(1));
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(document.activeElement).toBe(back);
    expect(scrollHost?.scrollTop).toBe(0);
  });

  it("leaves the task view alone when Back closes Archived while a restore is pending", async () => {
    let releaseArchive: (() => void) | undefined;
    const commands = {
      command: vi.fn(async () => {
        await new Promise<void>((resolve) => {
          releaseArchive = resolve;
        });
        return {};
      }),
    } as unknown as Commands;
    const archived = task("archived-a", "completed", {
      title: "Archive the old rollout plan",
      archived_at: "2026-12-30T12:34:00.000Z",
    });
    const view = render(() => (
      <Harness
        tasks={[]}
        archivedTasks={[archived]}
        archivedTasksLoaded
        onLoadArchived={vi.fn(async () => {})}
        commands={commands}
        permissionsOf={() => ({ canUnarchive: true }) as TaskPermissions}
        account={owner}
        groupReading
      />
    ));
    flush(() => fireEvent.click(view.getByRole("button", { name: "View archived" })));
    await waitFor(() => expect(view.getByRole("button", { name: "Restore" })).toBeTruthy());
    const scrollHost = view.container.querySelector<HTMLElement>("[data-test-scroll]");
    if (scrollHost) scrollHost.scrollTop = 120;
    const restore = view.getByRole<HTMLButtonElement>("button", { name: "Restore" });
    restore.focus();
    flush(() => fireEvent.click(restore));
    const back = view.getByRole<HTMLButtonElement>("button", { name: "Back to Tasks" });
    flush(() => fireEvent.click(back));
    await waitFor(() => expect(view.queryByRole("heading", { name: "Archived" })).toBeNull());
    if (scrollHost) scrollHost.scrollTop = 0;
    releaseArchive?.();
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(document.activeElement).toBe(view.getByRole("button", { name: "View archived" }));
    expect(scrollHost?.scrollTop).toBe(0);
  });

  it("keeps a tall restored row anchored at its title when scrollIntoView is unavailable", async () => {
    const originalRect = HTMLElement.prototype.getBoundingClientRect;
    const [archived, setArchived] = createSignal<TaskView[]>([
      task("archived-a", "completed", {
        title: "Archive the old rollout plan",
        archived_at: "2026-12-30T12:34:00.000Z",
      }),
      task("archived-b", "completed", {
        title: "Export feedback screenshots",
        archived_at: "2026-12-29T08:05:00.000Z",
      }),
    ]);
    const { commands } = commandSpy((name, args) => {
      if (name === "task_archive") {
        setArchived((rows) => rows.filter((row) => row.task !== args.task));
      }
      return {};
    });
    vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (
      this: HTMLElement,
    ) {
      if (this.matches("[data-test-scroll]")) {
        return {
          top: 100,
          bottom: 400,
          left: 0,
          right: 320,
          width: 320,
          height: 300,
          x: 0,
          y: 100,
          toJSON: () => ({}),
        } as DOMRect;
      }
      if (this.matches(".board-lanes__archived-open")) {
        return {
          top: 500,
          bottom: 900,
          left: 16,
          right: 304,
          width: 288,
          height: 400,
          x: 16,
          y: 500,
          toJSON: () => ({}),
        } as DOMRect;
      }
      return originalRect.call(this);
    });
    const view = render(() => (
      <Harness
        tasks={[]}
        archivedTasks={archived()}
        archivedTasksLoaded
        onLoadArchived={vi.fn(async () => {})}
        commands={commands}
        permissionsOf={() => ({ canUnarchive: true }) as TaskPermissions}
        account={owner}
        groupReading
      />
    ));
    flush(() => fireEvent.click(view.getByRole("button", { name: "View archived" })));
    await waitFor(() => expect(view.getAllByRole("button", { name: "Restore" })).toHaveLength(2));
    const restore = view.getAllByRole<HTMLButtonElement>("button", { name: "Restore" })[0]!;
    restore.focus();
    flush(() => fireEvent.click(restore));
    await waitFor(() =>
      expect(document.activeElement).toBe(
        view.container.querySelector('[data-archived-task="archived-b"]'),
      ),
    );
    const scrollHost = view.container.querySelector<HTMLElement>("[data-test-scroll]");
    expect(scrollHost?.scrollTop).toBe(396);
  });

  it("keeps the selected archived row and updates its fields when a refresh returns new objects", async () => {
    let releaseArchive: (() => void) | undefined;
    const [archived, setArchived] = createSignal<TaskView[]>([
      task("archived-a", "completed", {
        title: "Archive the old rollout plan",
        archived_at: "2026-12-30T12:34:00.000Z",
      }),
      task("archived-b", "completed", {
        title: "Export feedback screenshots",
        archived_at: "2026-12-29T08:05:00.000Z",
      }),
      task("archived-c", "completed", {
        title: "Old third title",
        archived_at: "2026-12-28T09:15:00.000Z",
      }),
    ]);
    const commands = {
      command: vi.fn(async () => {
        await new Promise<void>((resolve) => {
          releaseArchive = resolve;
        });
        setArchived([
          task("archived-b", "completed", {
            title: "Updated second title",
            archived_at: "2026-12-29T08:05:00.000Z",
          }),
          task("archived-c", "completed", {
            title: "Updated third title",
            archived_at: "2026-12-27T10:20:00.000Z",
          }),
        ]);
        return {};
      }),
    } as unknown as Commands;
    const view = render(() => (
      <Harness
        tasks={[]}
        archivedTasks={archived()}
        archivedTasksLoaded
        onLoadArchived={vi.fn(async () => {})}
        commands={commands}
        permissionsOf={(row) =>
          row.task === "archived-c" && row.archived_at === "2026-12-27T10:20:00.000Z"
            ? ({ canUnarchive: false } as TaskPermissions)
            : ({ canUnarchive: true } as TaskPermissions)
        }
        account={owner}
        groupReading
      />
    ));
    flush(() => fireEvent.click(view.getByRole("button", { name: "View archived" })));
    await waitFor(() => expect(view.getAllByRole("button", { name: "Restore" })).toHaveLength(3));
    const scrollHost = view.container.querySelector<HTMLElement>("[data-test-scroll]");
    if (scrollHost) scrollHost.scrollTop = 120;
    const restore = view.getAllByRole<HTMLButtonElement>("button", { name: "Restore" })[0]!;
    restore.focus();
    flush(() => fireEvent.click(restore));
    const thirdOpen = view.container.querySelector<HTMLButtonElement>(
      '[data-archived-task="archived-c"]',
    );
    if (!thirdOpen) throw new Error("no third archived row");
    const thirdRow = thirdOpen.closest("li");
    if (!thirdRow) throw new Error("no third archived row container");
    thirdOpen.focus();
    if (scrollHost) scrollHost.scrollTop = 40;
    releaseArchive?.();
    await waitFor(() => expect(view.getAllByRole("button", { name: "Restore" })).toHaveLength(1));
    await waitFor(() => expect(view.getByText("Updated third title")).toBeTruthy());
    expect(document.activeElement).toBe(thirdOpen);
    expect(thirdOpen.isConnected).toBe(true);
    expect(
      view.container.querySelector('[data-archived-task="archived-b"]')?.textContent,
    ).toContain("Updated second title");
    expect(thirdOpen.textContent).toContain("Updated third title");
    expect(thirdOpen.querySelector("time")?.getAttribute("datetime")).toBe(
      "2026-12-27T10:20:00.000Z",
    );
    expect(within(thirdRow).queryByRole("button", { name: "Restore" })).toBeNull();
    expect(scrollHost?.scrollTop).toBe(40);
  });

  it("keeps the empty-board class off a short archive opened from a blank board", async () => {
    const [archived, setArchived] = createSignal<TaskView[]>([
      task("archived-a", "completed", {
        title: "Archive the old rollout plan",
        archived_at: "2026-12-30T12:34:00.000Z",
      }),
      task("archived-b", "completed", {
        title: "Export feedback screenshots",
        archived_at: "2026-12-29T08:05:00.000Z",
      }),
    ]);
    const { commands } = commandSpy((name, args) => {
      if (name === "task_archive") {
        setArchived((rows) => rows.filter((row) => row.task !== args.task));
      }
      return {};
    });
    const view = render(() => (
      <Harness
        tasks={[]}
        archivedTasks={archived()}
        archivedTasksLoaded
        onLoadArchived={vi.fn(async () => {})}
        commands={commands}
        permissionsOf={() => ({ canUnarchive: true }) as TaskPermissions}
        account={owner}
        groupReading
      />
    ));
    await waitFor(() => expect(view.getByText("No Tasks yet.")).toBeTruthy());
    const root = view.container.querySelector(".board-lanes");
    expect(root?.classList.contains("board-lanes--empty")).toBe(true);
    flush(() => fireEvent.click(view.getByRole("button", { name: "View archived" })));
    await waitFor(() => expect(view.getByRole("heading", { name: "Archived" })).toBeTruthy());
    expect(root?.classList.contains("board-lanes--empty")).toBe(false);
    flush(() =>
      fireEvent.click(view.getAllByRole<HTMLButtonElement>("button", { name: "Restore" })[0]!),
    );
    await waitFor(() => expect(view.getAllByRole("button", { name: "Restore" })).toHaveLength(1));
    expect(root?.classList.contains("board-lanes--empty")).toBe(false);
  });

  it("keeps the non-group canceled summary without the group word space", async () => {
    const view = render(() => (
      <Harness tasks={[task("canceled-a", "canceled"), task("canceled-b", "canceled")]} />
    ));
    const summary = view.container.querySelector(".board-lanes__canceled > summary");
    expect(summary?.textContent).toBe("Canceled2");
  });

  it("scrolls a clipped restored row into view and leaves a visible target alone", async () => {
    const originalRect = HTMLElement.prototype.getBoundingClientRect;
    const scrolling = stubScrollIntoView();
    const [archived, setArchived] = createSignal<TaskView[]>([
      task("archived-a", "completed", {
        title: "Archive the old rollout plan",
        archived_at: "2026-12-30T12:34:00.000Z",
      }),
      task("archived-b", "completed", {
        title: "Export feedback screenshots",
        archived_at: "2026-12-29T08:05:00.000Z",
      }),
    ]);
    const { commands } = commandSpy((name, args) => {
      if (name === "task_archive") {
        setArchived((rows) => rows.filter((row) => row.task !== args.task));
      }
      return {};
    });
    let clipped = true;
    vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (
      this: HTMLElement,
    ) {
      if (this.matches("[data-test-scroll]")) {
        return {
          top: 100,
          bottom: 400,
          left: 0,
          right: 320,
          width: 320,
          height: 300,
          x: 0,
          y: 100,
          toJSON: () => ({}),
        } as DOMRect;
      }
      if (this.matches(".board-lanes__archived-open")) {
        const top = clipped ? 40 : 120;
        return {
          top,
          bottom: top + 50,
          left: 16,
          right: 304,
          width: 288,
          height: 50,
          x: 16,
          y: top,
          toJSON: () => ({}),
        } as DOMRect;
      }
      return originalRect.call(this);
    });
    const view = render(() => (
      <Harness
        tasks={[]}
        archivedTasks={archived()}
        archivedTasksLoaded
        onLoadArchived={vi.fn(async () => {})}
        commands={commands}
        permissionsOf={() => ({ canUnarchive: true }) as TaskPermissions}
        account={owner}
        groupReading
      />
    ));
    flush(() => fireEvent.click(view.getByRole("button", { name: "View archived" })));
    await waitFor(() => expect(view.getAllByRole("button", { name: "Restore" })).toHaveLength(2));
    const scrollHost = view.container.querySelector<HTMLElement>("[data-test-scroll]");
    if (scrollHost) scrollHost.scrollTop = 120;
    const restore = view.getAllByRole<HTMLButtonElement>("button", { name: "Restore" })[0]!;
    restore.focus();
    flush(() => fireEvent.click(restore));
    await waitFor(() =>
      expect(document.activeElement).toBe(
        view.container.querySelector('[data-archived-task="archived-b"]'),
      ),
    );
    expect(scrolling.targets.at(-1)).toBe(document.activeElement);
    expect(scrolling.mock.mock.calls.at(-1)?.[0]).toEqual({
      block: "nearest",
      inline: "nearest",
    });
    expect(scrollHost?.scrollTop).toBeGreaterThan(0);
    expect(scrollHost?.scrollTop).toBeLessThan(120);
    cleanup();
    clipped = false;
    scrolling.mock.mockClear();
    setArchived([
      task("archived-a", "completed", {
        title: "Archive the old rollout plan",
        archived_at: "2026-12-30T12:34:00.000Z",
      }),
      task("archived-b", "completed", {
        title: "Export feedback screenshots",
        archived_at: "2026-12-29T08:05:00.000Z",
      }),
    ]);
    const visibleView = render(() => (
      <Harness
        tasks={[]}
        archivedTasks={archived()}
        archivedTasksLoaded
        onLoadArchived={vi.fn(async () => {})}
        commands={commands}
        permissionsOf={() => ({ canUnarchive: true }) as TaskPermissions}
        account={owner}
        groupReading
      />
    ));
    flush(() => fireEvent.click(visibleView.getByRole("button", { name: "View archived" })));
    await waitFor(() =>
      expect(visibleView.getAllByRole("button", { name: "Restore" })).toHaveLength(2),
    );
    const visibleRestore = visibleView.getAllByRole<HTMLButtonElement>("button", {
      name: "Restore",
    })[0]!;
    visibleRestore.focus();
    flush(() => fireEvent.click(visibleRestore));
    await waitFor(() =>
      expect(document.activeElement).toBe(
        visibleView.container.querySelector('[data-archived-task="archived-b"]'),
      ),
    );
    expect(scrolling.mock).not.toHaveBeenCalled();
  });

  it("resets archived and expanded done views when the container changes", async () => {
    const rows = Array.from({ length: 12 }, (_, index) =>
      task(`done-${index}`, "completed", { changed_seq: String(index + 1) }),
    );
    const [container, setContainer] = createSignal("board-a");
    const onLoadArchived = vi.fn();
    const view = render(() => (
      <BoardTaskLanes
        containerKey={container()}
        tasks={rows}
        archivedTasks={[]}
        archivedTasksLoaded={true}
        onLoadArchived={onLoadArchived}
        titles={titlesFor(rows)}
        bots={[]}
        filter={noTaskFilter()}
        onFilterChange={() => {}}
        onOpen={() => {}}
      />
    ));
    await waitFor(() => expect(cardsIn(view.container, "done")).toHaveLength(10));
    flush(() =>
      fireEvent.click(
        view.getByRole<HTMLButtonElement>("button", { name: "Show 2 more completed" }),
      ),
    );
    expect(cardsIn(view.container, "done")).toHaveLength(12);
    flush(() =>
      fireEvent.click(view.getByRole<HTMLButtonElement>("button", { name: "View archived" })),
    );
    await waitFor(() => expect(onLoadArchived).toHaveBeenCalledTimes(1));
    expect(view.getByRole("heading", { name: "Archived" })).toBeTruthy();

    flush(() => setContainer("board-b"));
    await waitFor(() => expect(view.queryByRole("heading", { name: "Archived" })).toBeNull());
    expect(cardsIn(view.container, "done")).toHaveLength(10);
    expect(
      view.getByRole<HTMLButtonElement>("button", { name: "Show 2 more completed" }),
    ).toBeTruthy();
  });

  it("orders folded completed cards by numeric changed_seq", async () => {
    const rows = Array.from({ length: 11 }, (_, index) =>
      task(`done-${index}`, "completed", { changed_seq: String(90 + index) }),
    );
    const view = render(() => (
      <BoardTaskLanes
        tasks={rows}
        titles={titlesFor(rows)}
        bots={[]}
        filter={noTaskFilter()}
        onFilterChange={() => {}}
        onOpen={() => {}}
      />
    ));
    await waitFor(() => expect(view.container.querySelector('[data-task="done-10"]')).toBeTruthy());
    expect(view.container.querySelector('[data-task="done-0"]')).toBeNull();
    expect(
      view.getByRole<HTMLButtonElement>("button", { name: "Show 1 more completed" }),
    ).toBeTruthy();
  });
});
