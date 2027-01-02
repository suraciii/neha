// The Board lanes stack from their own content width: the same 880px size
// container decides both lane order and every stacked visual. Wide columns keep
// their sticky headings; the stacked list has one persistent current-group bar
// and ordinary in-flow separators. Cards say only what their state supports.

import { cleanup, fireEvent, render, waitFor, within } from "@solidjs/testing-library";
import type { JSX } from "@solidjs/web";
import { createSignal, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { Account, BoardView, Bot, Commands, TaskState, TaskView } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import {
  noTaskFilter,
  setSpaceExternalOrigin,
  type TaskFilter,
  type TaskLiveInfo,
  type TaskPermissions,
  type TaskRequestItem,
  taskPermissions,
} from "@/shared/lib/domain";
import { stubMatchMedia, stubScrollIntoView } from "@/test/browserEnv";
import { botOf as buildBot } from "@/test/builders";
import BoardTaskLanes, {
  type BoardTaskAttachment,
  BoardTaskFilter,
  type BoardTaskSource,
  focusTaskFilterAfterClear,
} from "./BoardLanes";

function botOf(id: string, name: string): Bot {
  return buildBot({ id, name, computer: "c1", chat: `chat-${id}` });
}

function task(id: string, state: TaskState, overrides: Partial<TaskView> = {}): TaskView {
  return {
    task: id,
    group: "board1",
    root_message: `m-${id}`,
    thread: `m-${id}`,
    owner: "u1",
    assignee: null,
    tags: [],
    needs: [],
    state,
    active_run: null,
    claimed_by: null,
    created: "2026-01-01T00:00:00.000Z",
    changed_seq: id,
    ...overrides,
  };
}

function titlesFor(rows: TaskView[]): Record<string, string> {
  return Object.fromEntries(rows.map((row) => [row.thread, `Title ${row.task}`]));
}

interface HarnessProps {
  containerKey?: string;
  tasks: TaskView[] | (() => TaskView[]);
  titles?: Record<string, string>;
  bots?: Bot[];
  deletedBots?: Array<{ bot: string; name: string }>;
  requestEntries?: Record<string, TaskRequestItem[]>;
  dependentsByTask?: Record<string, number>;
  sourceOf?: (row: TaskView) => BoardTaskSource | null;
  attachmentOf?: (row: TaskView) => BoardTaskAttachment | null;
  filtersOpen?: boolean;
  emptyTitle?: string;
  emptyDescription?: string;
  initialFilter?: TaskFilter;
  onOpen?: (row: TaskView) => void;
  onEdit?: (row: TaskView) => void;
  restoreFocus?: string | null;
  onFocusRestored?: () => void;
  groupReading?: boolean;
  barActions?: JSX.Element;
  filterInfo?: JSX.Element;
  liveOf?: (task: TaskView) => TaskLiveInfo | null;
  notRunningCount?: number;
  isTaskNotRunning?: (task: TaskView) => boolean;
  account?: Account;
  commands?: Commands;
  permissionsOf?: (task: TaskView) => TaskPermissions | null;
  archivedTasks?: TaskView[];
  archivedTasksLoaded?: boolean;
  archivedTasksLoading?: boolean;
  archivedTasksError?: string | null;
  onLoadArchived?: (force?: boolean) => void | Promise<void>;
  onCreateTask?: () => void;
  archiveReturnFallback?: () => HTMLElement | undefined;
}

function Harness(props: HarnessProps) {
  const [filter, setFilter] = createSignal<TaskFilter>(props.initialFilter ?? noTaskFilter());
  const [filtersOpen, setFiltersOpen] = createSignal(props.filtersOpen ?? false);
  const rows = () => (typeof props.tasks === "function" ? props.tasks() : props.tasks);
  let filterTrigger: HTMLButtonElement | undefined;
  let filterPanel: HTMLDivElement | undefined;
  const focusAfterFilterCleared = () => focusTaskFilterAfterClear(filterPanel, filterTrigger);
  return (
    <div>
      <button
        type="button"
        data-test-filter-trigger
        ref={(element) => {
          filterTrigger = element;
        }}
      >
        Filter Tasks
      </button>
      <BoardTaskFilter
        tasks={rows()}
        bots={props.bots ?? []}
        filter={filter()}
        notRunningCount={props.notRunningCount}
        isTaskNotRunning={props.isTaskNotRunning}
        open={filtersOpen()}
        onOpenChange={setFiltersOpen}
        onFilterChange={setFilter}
        onFilterCleared={focusAfterFilterCleared}
        panelRef={(element) => {
          filterPanel = element;
        }}
      />
      <div data-test-scroll style={{ "overflow-y": "auto" }}>
        <BoardTaskLanes
          containerKey={props.containerKey}
          tasks={rows()}
          titles={props.titles ?? titlesFor(rows())}
          bots={props.bots ?? []}
          deletedBots={props.deletedBots}
          filter={filter()}
          onFilterChange={setFilter}
          onFilterCleared={focusAfterFilterCleared}
          requestEntries={props.requestEntries}
          dependentsByTask={props.dependentsByTask}
          liveOf={props.liveOf}
          sourceOf={props.sourceOf}
          attachmentOf={props.attachmentOf}
          emptyTitle={props.emptyTitle}
          emptyDescription={props.emptyDescription}
          onOpen={props.onOpen ?? (() => {})}
          onEdit={props.onEdit}
          restoreFocus={props.restoreFocus ?? null}
          onFocusRestored={props.onFocusRestored}
          groupReading={props.groupReading}
          barActions={props.barActions}
          filterInfo={props.filterInfo}
          account={props.account}
          commands={props.commands}
          permissionsOf={props.permissionsOf}
          archivedTasks={props.archivedTasks}
          archivedTasksLoaded={props.archivedTasksLoaded}
          archivedTasksLoading={props.archivedTasksLoading}
          archivedTasksError={props.archivedTasksError}
          onLoadArchived={props.onLoadArchived}
          onCreateTask={props.onCreateTask}
          archiveReturnFallback={props.archiveReturnFallback}
        />
      </div>
    </div>
  );
}

function cardsIn(container: ParentNode, lane: string): string[] {
  return [
    ...container.querySelectorAll<HTMLButtonElement>(`[data-lane="${lane}"] [data-task]`),
  ].map((card) => card.dataset.task ?? "");
}

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
  Reflect.deleteProperty(navigator, "clipboard");
  flush(() => setSpaceExternalOrigin(null));
  flush(() => setLocale("en-US"));
});

describe("BoardTaskLanes cards", () => {
  it("projects in_progress requests into Needs attention, shows blocked reasons, and keeps four lanes", async () => {
    const rows = [
      task("waiting-1", "waiting", { needs: ["done-1"] }),
      task("claimed-1", "claimed", { active_run: "run-1", claimed_by: "bot-a" }),
      task("progress-1", "in_progress"),
      task("blocked-reason", "blocked", { state_reason: "Waiting on owner D1–D2" }),
      task("blocked-fallback", "blocked"),
      task("progress-approval", "in_progress"),
      task("done-1", "completed"),
    ];
    const requestEntries: Record<string, TaskRequestItem[]> = {
      "progress-approval": [{ id: "a1", kind: "approval", summary: "Use the browser" }],
    };
    const view = render(() => (
      <Harness tasks={rows} bots={[botOf("bot-a", "Assigned")]} requestEntries={requestEntries} />
    ));
    await waitFor(() => expect(view.container.querySelectorAll("[data-lane]")).toHaveLength(4));

    expect(cardsIn(view.container, "todo")).toEqual(["waiting-1"]);
    expect(cardsIn(view.container, "doing")).toEqual(["claimed-1", "progress-1"]);
    expect(cardsIn(view.container, "attention")).toEqual([
      "progress-approval",
      "blocked-reason",
      "blocked-fallback",
    ]);
    expect(cardsIn(view.container, "done")).toEqual(["done-1"]);
    expect(view.container.querySelectorAll("[data-lane]")).toHaveLength(4);

    expect(view.container.querySelector('[data-task="blocked-reason"]')?.textContent).toContain(
      "Waiting on owner D1–D2",
    );
    expect(view.container.querySelector('[data-task="blocked-fallback"]')?.textContent).toContain(
      "Waiting for a reply",
    );
    expect(view.container.querySelector('[data-task="progress-1"]')?.textContent).toContain(
      "Not running",
    );
    const projected = view.container.querySelector('[data-task="progress-approval"]')?.textContent;
    expect(projected).toContain("Waiting for your approval");
    expect(projected).toContain("Use the browser");
  });

  it("shows Not running only for an active Task without live execution", async () => {
    const view = render(() => (
      <Harness
        tasks={[
          task("idle-progress", "in_progress"),
          task("running-progress", "in_progress", { active_run: "run-1" }),
        ]}
      />
    ));
    await waitFor(() =>
      expect(view.container.querySelectorAll("button[data-task]")).toHaveLength(2),
    );
    expect(view.container.querySelector('[data-task="idle-progress"]')?.textContent).toContain(
      "Not running",
    );
    expect(
      view.container.querySelector('[data-task="running-progress"]')?.textContent,
    ).not.toContain("Not running");
  });

  it("renders live idle/failed cues on doing cards and toggles the on-demand Not running filter", async () => {
    const rows = [
      task("idle-1", "in_progress"),
      task("failed-1", "in_progress"),
      task("bg-1", "in_progress"),
      task("loading-1", "claimed"),
      task("done-1", "completed"),
    ];
    const liveMap: Record<string, TaskLiveInfo | null> = {
      "idle-1": { activity: "idle", lastActivity: "2026-01-01T09:30:00.000Z" },
      "failed-1": { activity: "failed" },
      "bg-1": { activity: "running" },
      "loading-1": null,
      "done-1": { activity: "idle" },
    };
    const isNotRunning = (row: TaskView) => {
      const live = liveMap[row.task] ?? null;
      return (
        (row.state === "in_progress" || row.state === "claimed") &&
        live !== null &&
        (live.activity === "idle" || live.activity === "failed")
      );
    };
    const view = render(() => (
      <Harness
        tasks={rows}
        groupReading
        filtersOpen
        liveOf={(row) => liveMap[row.task] ?? null}
        notRunningCount={2}
        isTaskNotRunning={isNotRunning}
      />
    ));
    await waitFor(() =>
      expect(view.container.querySelectorAll("button[data-task]")).toHaveLength(5),
    );
    expect(view.container.querySelector('[data-task="idle-1"]')?.textContent).toContain(
      "Not running",
    );
    expect(view.container.querySelector('[data-task="failed-1"]')?.textContent).toContain("Failed");
    expect(view.container.querySelector('[data-task="bg-1"]')?.textContent).not.toContain(
      "Not running",
    );
    expect(view.container.querySelector('[data-task="loading-1"]')?.textContent).not.toContain(
      "Not running",
    );

    const chip = view.getByRole("button", { name: "Not running · 2" });
    flush(() => fireEvent.click(chip));
    await waitFor(() =>
      expect(
        [...view.container.querySelectorAll<HTMLButtonElement>("button[data-task]")].map(
          (card) => card.dataset.task,
        ),
      ).toEqual(["idle-1", "failed-1"]),
    );

    // Retaining the chip while open keeps focus in place if unchecked at count 0.
    cleanup();
    const zeroView = render(() => (
      <Harness
        tasks={[task("bg-1", "in_progress")]}
        initialFilter={{ tags: [], assignee: null, notRunning: true }}
        filtersOpen
        liveOf={() => ({ activity: "running" })}
        notRunningCount={0}
        isTaskNotRunning={() => false}
      />
    ));
    const retained = zeroView.getByRole("button", { name: "Not running" });
    retained.focus();
    flush(() => fireEvent.click(retained));
    expect(zeroView.getByRole("button", { name: "Not running" })).toBe(retained);
  });

  it("orders ready before waiting, and own requests before failures and other blocks", async () => {
    const rows = [
      task("wait-1", "waiting", { needs: ["ready-1"] }),
      task("ready-1", "ready"),
      task("wait-2", "waiting", { needs: ["gone"] }),
      task("blocked-1", "blocked"),
      task("failed-1", "failed"),
      task("ask-1", "blocked"),
      task("ask-2", "blocked"),
      task("approval-1", "blocked"),
      task("claimed-1", "claimed", { assignee: "bot-a", claimed_by: "bot-b" }),
      task("done-1", "completed"),
    ];
    const requestEntries: Record<string, TaskRequestItem[]> = {
      "ask-1": [{ id: "q1", kind: "question", summary: "Which colour?" }],
      "ask-2": [
        { id: "q2", kind: "question", summary: "Which room?" },
        { id: "a1", kind: "approval", summary: "Write the report" },
      ],
      "approval-1": [{ id: "a2", kind: "approval", summary: "Use the browser" }],
    };
    const view = render(() => (
      <Harness
        tasks={rows}
        bots={[botOf("bot-a", "Assigned"), botOf("bot-b", "Worker")]}
        requestEntries={requestEntries}
        attachmentOf={(row) =>
          row.task === "done-1" ? { icon: "book", label: "Includes a Page" } : null
        }
      />
    ));
    await waitFor(() =>
      expect(view.container.querySelectorAll(".board-lanes__lane")).toHaveLength(4),
    );

    // The to-do lane reads ready first, then waiting work in its original order.
    expect(cardsIn(view.container, "todo")).toEqual(["ready-1", "wait-1", "wait-2"]);
    expect(
      view.container.querySelector('[data-task="wait-1"] .board-lanes__why')?.textContent,
    ).toContain("Title ready-1");
    expect(
      view.container.querySelector('[data-task="wait-2"] .board-lanes__why')?.textContent,
    ).toContain("Waiting on prerequisites");
    expect(
      view.container.querySelector('[data-task="ready-1"] .board-lanes__why')?.textContent,
    ).toContain("Ready to claim");

    // Needs attention: own requests first, then the failed run, then other blocks.
    expect(cardsIn(view.container, "attention")).toEqual([
      "ask-1",
      "ask-2",
      "approval-1",
      "failed-1",
      "blocked-1",
    ]);
    // The lane counts the Tasks, not each of their requests.
    expect(
      view.container.querySelector('[data-lane="attention"] .board-lanes__count')?.textContent,
    ).toBe("5");
    const ask = view.container.querySelector('[data-task="ask-1"]');
    // One Question is its own safe summary; the redundant waiting pill is gone.
    expect(ask?.querySelector(".board-lanes__request")).toBeNull();
    expect(ask?.querySelector(".board-lanes__preview")?.textContent).toBe("Which colour?");
    // A request replaces the generic blocked line with the safe summary.
    expect(ask?.querySelector(".board-lanes__why")).toBeNull();
    // Several requests on one Task carry the count in the chip.
    const many = view.container.querySelector('[data-task="ask-2"]');
    expect(many?.querySelector(".board-lanes__request")?.textContent).toContain(
      "Waiting on you · 2",
    );
    expect(many?.querySelector(".board-lanes__preview")?.textContent).toBe("Which room?");
    expect(
      view.container.querySelector('[data-task="approval-1"] .board-lanes__request')?.textContent,
    ).toContain("Waiting for your approval");
    expect(
      view.container.querySelector('[data-task="failed-1"] .board-lanes__why')?.textContent,
    ).toContain("Run failed");
    expect(
      view.container.querySelector('[data-task="failed-1"] .board-lanes__why')?.className,
    ).toContain("board-lanes__why--failed");
    expect(
      view.container.querySelector('[data-task="blocked-1"] .board-lanes__why')?.textContent,
    ).toContain("Waiting for a reply");

    // The Bot working the Task leads the assignment; no invented percentage.
    const claimed = view.container.querySelector('[data-task="claimed-1"]');
    expect(claimed?.querySelector(".board-lanes__person")?.textContent).toContain("Worker");
    expect(claimed?.querySelector(".board-lanes__person")?.textContent).not.toContain("Assigned");
    expect(claimed?.textContent).not.toContain("%");

    // A reliable attachment is one quiet line inside the same card button.
    const done = view.container.querySelector('[data-task="done-1"]');
    expect(done?.querySelector(".board-lanes__attachment")?.textContent).toContain(
      "Includes a Page",
    );
    expect(done?.querySelectorAll("button")).toHaveLength(0);
  });

  it("shows a source instead of labels in the overview and keeps labels on a Board", () => {
    const rows = [
      task("board-card", "ready", { group: "board1", tags: ["design"] }),
      task("group-card", "ready", { group: "group1", tags: ["teaching"] }),
      task("unknown-card", "ready", { group: "gone", tags: ["misc"] }),
    ];
    const sources: Record<string, BoardTaskSource> = {
      board1: { icon: "kanban", label: "Launch Board" },
      group1: { icon: "users", label: "Design Group" },
    };
    const view = render(() => (
      <Harness
        tasks={rows}
        sourceOf={(row) => sources[row.group] ?? null}
        dependentsByTask={{ "board-card": 2 }}
      />
    ));
    const board = view.container.querySelector('[data-task="board-card"]');
    expect(board?.querySelector(".board-lanes__source")?.textContent).toContain("Launch Board");
    expect(
      board?.querySelector(".board-lanes__source use")?.getAttribute("href") ??
        board?.querySelector(".board-lanes__source use")?.getAttribute("xlink:href"),
    ).toContain("i-kanban");
    expect(board?.querySelector(".board-lanes__labels")).toBeNull();
    expect(board?.querySelector(".board-lanes__ahead")?.textContent).toContain("2 Tasks");

    const group = view.container.querySelector('[data-task="group-card"]');
    expect(group?.querySelector(".board-lanes__source")?.textContent).toContain("Design Group");
    expect(group?.querySelector(".board-lanes__source use")?.getAttribute("href")).toContain(
      "i-users",
    );
    expect(group?.querySelector(".board-lanes__labels")).toBeNull();

    // Unknown source: omit it rather than guessing or leaking a raw id.
    const unknown = view.container.querySelector('[data-task="unknown-card"]');
    expect(unknown?.querySelector(".board-lanes__source")).toBeNull();
    expect(unknown?.querySelector(".board-lanes__labels")).toBeNull();
    expect(unknown?.textContent).not.toContain("gone");

    // A single Board shows labels and never a source.
    const single = render(() => (
      <Harness tasks={rows} dependentsByTask={{ "board-card": 2 }} attachmentOf={() => null} />
    ));
    const labeled = single.container.querySelector('[data-task="board-card"]');
    expect(labeled?.querySelector(".board-lanes__source")).toBeNull();
    expect(labeled?.querySelector(".board-lanes__labels")?.textContent).toBe("design");
    expect(labeled?.querySelector(".board-lanes__ahead")?.textContent).toContain("2 Tasks");
  });

  it("folds canceled work and shows its source in the overview", async () => {
    const rows = [
      task("active", "ready", { tags: ["keep"] }),
      task("canceled", "canceled", { tags: ["done"], group: "group1" }),
    ];
    const view = render(() => (
      <Harness
        tasks={rows}
        filtersOpen
        sourceOf={(row) =>
          row.group === "group1" ? { icon: "users", label: "Design Group" } : null
        }
      />
    ));
    const details = view.container.querySelector<HTMLDetailsElement>("details");
    if (!details) throw new Error("no canceled section");
    expect(details.open).toBe(false);

    // Matching only canceled work opens the fold and hides the four empty lanes.
    const scope = [...view.container.querySelectorAll<HTMLButtonElement>(".chip")].find(
      (chip) => chip.textContent?.trim() === "done",
    );
    if (!scope) throw new Error("no canceled tag chip");
    flush(() => fireEvent.click(scope));
    await waitFor(() => expect(details.open).toBe(true));
    expect(view.container.querySelectorAll("[data-lane]")).toHaveLength(0);
    const canceled = view.container.querySelector('[data-task="canceled"]');
    expect(canceled?.querySelector(".board-lanes__source")?.textContent).toContain("Design Group");
    expect(canceled?.querySelector(".board-lanes__labels")).toBeNull();
  });

  it("distinguishes no Tasks from no filter match through its empty copy", () => {
    const empty = render(() => (
      <Harness
        tasks={[]}
        emptyTitle="No readable Tasks yet."
        emptyDescription="Tasks you can read appear here."
      />
    ));
    expect(empty.container.querySelector(".empty-state")?.textContent).toContain(
      "No readable Tasks yet.",
    );
    expect(empty.container.querySelector(".empty-state")?.textContent).toContain(
      "Tasks you can read appear here.",
    );

    const filtered = render(() => <Harness tasks={[task("t1", "ready", { tags: ["design"] })]} />);
    expect(filtered.container.querySelector(".board-lanes--sparse")).toBeTruthy();
    // Filtering by an assignee with no match leaves the filter empty state.
    const noMatch = render(() => (
      <Harness
        tasks={[task("t1", "ready", { tags: ["design"] })]}
        initialFilter={{ tags: [], assignee: "bot-gone" }}
        emptyTitle="No readable Tasks yet."
        emptyDescription="Tasks you can read appear here."
      />
    ));
    expect(noMatch.container.querySelector(".empty-state")?.textContent).toContain(
      "No Tasks match these filters.",
    );
    expect(noMatch.container.querySelector(".empty-state")?.textContent).not.toContain(
      "No readable Tasks yet.",
    );
    expect(noMatch.container.querySelector(".empty-state button")?.textContent).toContain(
      "Clear filters",
    );
  });

  it("auto-opens only when the visible set becomes canceled-only and keeps a manual fold choice through refreshes", async () => {
    const [rows, setRows] = createSignal<TaskView[]>([
      task("active", "ready", { tags: ["keep"] }),
      task("canceled-a", "canceled", { tags: ["dim"] }),
    ]);
    const view = render(() => <Harness tasks={rows} filtersOpen />);
    const details = () => view.container.querySelector<HTMLDetailsElement>("details");
    const toggle = () => {
      const summary = details()?.querySelector<HTMLElement>("summary");
      if (!summary) throw new Error("no canceled summary");
      flush(() => fireEvent.click(summary));
    };
    const chip = (label: string) => {
      const found = [
        ...view.container.querySelectorAll<HTMLButtonElement>(".board-lanes__filter-panel .chip"),
      ].find((known) => known.textContent?.trim() === label);
      if (!found) throw new Error(`no filter chip ${label}`);
      flush(() => fireEvent.click(found));
    };
    const open = () => details()?.open ?? false;

    // Mixed work keeps the canceled fold closed.
    expect(details()).toBeTruthy();
    expect(open()).toBe(false);

    // Filtering down to canceled-only opens it automatically.
    chip("dim");
    await waitFor(() =>
      expect(view.container.querySelectorAll(".board-lanes__card")).toHaveLength(1),
    );
    await waitFor(() => expect(open()).toBe(true));

    // A manual close survives a refresh with new Task arrays and a new count
    // while the visible set stays canceled-only.
    toggle();
    await waitFor(() => expect(open()).toBe(false));
    flush(() =>
      setRows([
        task("active", "ready", { tags: ["keep"] }),
        task("canceled-a", "canceled", { tags: ["dim"] }),
        task("canceled-b", "canceled", { tags: ["dim"] }),
      ]),
    );
    await waitFor(() => expect(details()?.querySelectorAll("[data-task]")).toHaveLength(2));
    expect(open()).toBe(false);

    // A manual open also survives another refresh while the condition holds.
    toggle();
    await waitFor(() => expect(open()).toBe(true));
    flush(() =>
      setRows([
        task("active", "ready", { tags: ["keep"] }),
        task("canceled-a", "canceled", { tags: ["dim"] }),
        task("canceled-b", "canceled", { tags: ["dim"] }),
        task("canceled-c", "canceled", { tags: ["dim"] }),
      ]),
    );
    await waitFor(() => expect(details()?.querySelectorAll("[data-task]")).toHaveLength(3));
    expect(open()).toBe(true);

    // Leaving canceled-only keeps the manual choice; entering it again opens.
    toggle();
    await waitFor(() => expect(open()).toBe(false));
    chip("All tags");
    await waitFor(() =>
      expect(view.container.querySelectorAll(".board-lanes__card")).toHaveLength(4),
    );
    expect(open()).toBe(false);
    chip("dim");
    await waitFor(() =>
      expect(view.container.querySelectorAll(".board-lanes__card")).toHaveLength(3),
    );
    await waitFor(() => expect(open()).toBe(true));

    // No canceled Task left resets the fold; a later mixed refresh stays closed.
    flush(() => setRows([task("active", "ready", { tags: ["keep"] })]));
    await waitFor(() => expect(details()).toBeNull());
    chip("All tags");
    await waitFor(() => expect(view.container.querySelector('[data-task="active"]')).toBeTruthy());
    flush(() =>
      setRows([
        task("active", "ready", { tags: ["keep"] }),
        task("canceled-d", "canceled", { tags: ["dim"] }),
      ]),
    );
    await waitFor(() => expect(details()).toBeTruthy());
    expect(open()).toBe(false);

    // Manual open in a mixed set is preserved across a normal Task refresh.
    toggle();
    await waitFor(() => expect(open()).toBe(true));
    flush(() =>
      setRows([
        task("active", "ready", { tags: ["keep"] }),
        task("active-2", "ready", { tags: ["keep"] }),
        task("canceled-d", "canceled", { tags: ["dim"] }),
      ]),
    );
    await waitFor(() => expect(view.container.querySelectorAll("[data-task]")).toHaveLength(3));
    expect(open()).toBe(true);
  });

  it("summarizes an active filter above the lanes and lets the reader edit or clear it", async () => {
    const rows = [
      task("design-1", "ready", { tags: ["design"] }),
      task("review-1", "ready", { tags: ["review"] }),
    ];
    const view = render(() => (
      <Harness tasks={rows} initialFilter={{ tags: ["design"], assignee: null }} />
    ));
    await waitFor(() =>
      expect(view.container.querySelectorAll(".board-lanes__card")).toHaveLength(1),
    );

    // The summary is a sibling of the scrolling lanes, never part of them.
    const filter = view.container.querySelector(".task-filter");
    const scroller = view.container.querySelector("[data-test-scroll]");
    expect(filter).toBeTruthy();
    expect(scroller?.contains(filter)).toBe(false);
    const summary = view.container.querySelector<HTMLButtonElement>(".task-filter__open");
    if (!summary) throw new Error("no filter summary");
    expect(summary.textContent).toContain("design");
    expect(summary.textContent).toContain("1 shown");
    expect(summary.getAttribute("aria-label")).toContain("design");
    expect(
      view.container
        .querySelector<HTMLButtonElement>(".task-filter__clear")
        ?.getAttribute("aria-label"),
    ).toBe("Clear filters");

    // The summary opens the panel with the current choice already selected.
    flush(() => fireEvent.click(summary));
    await waitFor(() =>
      expect(view.container.querySelector(".board-lanes__filter-panel")).toBeTruthy(),
    );
    await waitFor(() =>
      expect(
        view.container
          .querySelector(".board-lanes__filter-panel")
          ?.contains(document.activeElement),
      ).toBe(true),
    );
    expect(view.container.querySelector(".task-filter__open")).toBeNull();
    const design = [...view.container.querySelectorAll<HTMLButtonElement>(".chip")].find(
      (chip) => chip.textContent?.trim() === "design",
    );
    expect(design?.getAttribute("aria-pressed")).toBe("true");
    const clear = view.container.querySelector<HTMLButtonElement>(".board-lanes__clear");
    if (!clear) throw new Error("no filter clear action");
    flush(() => fireEvent.click(clear));
    await waitFor(() =>
      expect(view.container.querySelectorAll(".board-lanes__card")).toHaveLength(2),
    );
    expect(view.container.querySelector(".task-filter__open")).toBeNull();
    expect(document.activeElement).toBe(
      view.container.querySelector(".board-lanes__filter-panel .chip"),
    );

    // Clearing from the summary itself works without opening the panel.
    const filtered = render(() => (
      <Harness tasks={rows} initialFilter={{ tags: ["review"], assignee: null }} />
    ));
    await waitFor(() =>
      expect(filtered.container.querySelector(".task-filter__open")).toBeTruthy(),
    );
    const summaryClear = filtered.container.querySelector<HTMLButtonElement>(".task-filter__clear");
    if (!summaryClear) throw new Error("no summary clear action");
    flush(() => fireEvent.click(summaryClear));
    await waitFor(() =>
      expect(filtered.container.querySelectorAll(".board-lanes__card")).toHaveLength(2),
    );
    expect(filtered.container.querySelector(".task-filter")).toBeNull();
    expect(document.activeElement).toBe(
      filtered.container.querySelector("[data-test-filter-trigger]"),
    );

    // The empty-result clear uses the same page-owned focus return.
    const noMatch = render(() => (
      <Harness tasks={rows} initialFilter={{ tags: [], assignee: "bot-gone" }} />
    ));
    const emptyClear = noMatch.container.querySelector<HTMLButtonElement>(".empty-state button");
    if (!emptyClear) throw new Error("no empty-result clear");
    flush(() => fireEvent.click(emptyClear));
    await waitFor(() =>
      expect(noMatch.container.querySelectorAll(".board-lanes__card")).toHaveLength(2),
    );
    expect(document.activeElement).toBe(
      noMatch.container.querySelector("[data-test-filter-trigger]"),
    );
  });
});

describe("BoardTaskLanes stacked current group", () => {
  function installNarrow(reduced = false): void {
    stubMatchMedia({
      matches: (query) =>
        query.includes("prefers-reduced-motion") ? reduced : query.includes("max-width: 900px"),
    });
  }

  interface LaneBox {
    top: number;
    bottom: number;
  }

  interface LayoutState {
    width: number;
    boxes: Record<string, LaneBox>;
  }

  const defaultBoxes = (): Record<string, LaneBox> => ({
    attention: { top: 0, bottom: 190 },
    doing: { top: 200, bottom: 370 },
    todo: { top: 380, bottom: 550 },
    done: { top: 560, bottom: 730 },
  });

  function installLayout(state: LayoutState): void {
    const originalRect = HTMLElement.prototype.getBoundingClientRect;
    vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (
      this: HTMLElement,
    ) {
      const rect = originalRect.call(this);
      if (this.classList?.contains("board-lanes")) {
        return { ...rect, width: state.width, height: 900, top: 0 } as DOMRect;
      }
      if (this.hasAttribute("data-test-scroll") || this.hasAttribute("data-test-page")) {
        return { ...rect, width: state.width, height: 400, top: 0 } as DOMRect;
      }
      if (this.classList?.contains("board-lanes__canceled")) {
        const box = state.boxes.canceled ?? { top: 0, bottom: 0 };
        return {
          ...rect,
          top: box.top,
          bottom: box.bottom,
          height: box.bottom - box.top,
        } as DOMRect;
      }
      if (this.matches?.("[data-lane]")) {
        const lane = (this as HTMLElement).dataset.lane ?? "";
        const box = state.boxes[lane] ?? { top: 0, bottom: 0 };
        return {
          ...rect,
          top: box.top,
          bottom: box.bottom,
          height: box.bottom - box.top,
        } as DOMRect;
      }
      return rect;
    });
  }

  function installScrollIntoView() {
    return stubScrollIntoView().mock;
  }

  function installScrollMetrics(scroller: HTMLElement): void {
    Object.defineProperty(scroller, "clientHeight", { configurable: true, value: 400 });
    Object.defineProperty(scroller, "scrollHeight", { configurable: true, value: 1000 });
  }

  const stackedRows = () => [
    task("attention-1", "blocked"),
    task("doing-1", "claimed"),
    task("todo-1", "ready"),
    task("done-1", "completed"),
  ];

  function currentLane(container: ParentNode): string | null {
    return container.querySelector<HTMLElement>(".board-lanes__current")?.dataset.current ?? null;
  }

  function jumpControl(container: ParentNode): HTMLButtonElement {
    const control = container.querySelector<HTMLButtonElement>(
      ".board-lanes__current .board-lanes__jump-control",
    );
    if (!control) throw new Error("no current-group jump control");
    return control;
  }

  async function openJumpMenu(container: ParentNode): Promise<HTMLButtonElement> {
    const trigger = jumpControl(container);
    trigger.focus();
    flush(() => fireEvent.click(trigger));
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeTruthy());
    return trigger;
  }

  function chooseJump(lane: string): void {
    const item = document.querySelector<HTMLButtonElement>(`[data-lane-jump="${lane}"]`);
    if (!item) throw new Error(`no ${lane} jump row`);
    flush(() => fireEvent.click(item));
  }

  function dispatchScroll(container: ParentNode): void {
    container.querySelector("[data-test-scroll]")?.dispatchEvent(new Event("scroll"));
  }

  it("keeps wide columns unmarked and moves one persistent bar between stacked and wide layouts", async () => {
    installNarrow();
    const layout: LayoutState = { width: 900, boxes: defaultBoxes() };
    installLayout(layout);
    const view = render(() => <Harness tasks={stackedRows()} />);
    await waitFor(() =>
      expect(view.container.querySelectorAll(".board-lanes__lane")).toHaveLength(4),
    );

    // Wide columns are read together: no current bar, mark, or initial focus.
    expect(document.activeElement).toBe(document.body);
    expect(view.container.querySelector(".board-lanes__current")).toBeNull();
    expect(view.queryByRole("button", { name: /^Jump to group/ })).toBeNull();
    for (const title of view.container.querySelectorAll(".board-lanes__lane-title")) {
      expect(title.classList.contains("is-current")).toBe(false);
      expect(title.classList.contains("sr-only")).toBe(false);
      expect(title.hasAttribute("data-current")).toBe(false);
    }

    layout.width = 700;
    window.dispatchEvent(new Event("resize"));
    await waitFor(() => expect(currentLane(view.container)).toBe("attention"));
    const current = view.container.querySelector<HTMLElement>(".board-lanes__current");
    const reading = view.container.querySelector(".board-lanes__reading");
    expect(current?.dataset.current).toBe("attention");
    expect(reading?.contains(current)).toBe(true);
    expect(view.container.querySelectorAll(".board-lanes__jump-control")).toHaveLength(1);
    const titles = [...view.container.querySelectorAll<HTMLElement>(".board-lanes__lane-title")];
    expect(titles[0]?.classList.contains("sr-only")).toBe(true);
    expect(titles[0]?.closest("section")?.getAttribute("aria-labelledby")).toBe(titles[0]?.id);
    for (const title of titles.slice(1)) expect(title.classList.contains("sr-only")).toBe(false);

    // Widening removes the bar and an open menu without losing the keyboard.
    await openJumpMenu(view.container);
    layout.width = 900;
    window.dispatchEvent(new Event("resize"));
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeNull());
    await waitFor(() => expect(view.container.querySelector(".board-lanes__current")).toBeNull());
    await waitFor(() =>
      expect(document.activeElement).toBe(view.container.querySelector(".board-lanes")),
    );
    for (const title of view.container.querySelectorAll(".board-lanes__lane-title")) {
      expect(title.classList.contains("is-current")).toBe(false);
      expect(title.classList.contains("sr-only")).toBe(false);
      expect(title.hasAttribute("data-current")).toBe(false);
    }
  });

  it("renders a static single-group bar without a button, chevron, or menu", async () => {
    installNarrow();
    installLayout({ width: 700, boxes: { todo: { top: 0, bottom: 190 } } });
    const view = render(() => <Harness tasks={[task("todo-1", "ready")]} />);
    await waitFor(() => expect(currentLane(view.container)).toBe("todo"));
    const current = view.container.querySelector<HTMLElement>(".board-lanes__current");
    expect(current?.textContent).toContain("To start");
    expect(current?.textContent).toContain("1");
    expect(current?.querySelector("button")).toBeNull();
    expect(current?.querySelector('use[href$="i-chevron-down"]')).toBeNull();
    expect(view.queryByRole("button", { name: /Jump to group/ })).toBeNull();
    expect(document.querySelector('[role="menu"]')).toBeNull();
  });

  it("lists every active group in stacked order and marks the current menu item", async () => {
    installNarrow();
    installLayout({ width: 700, boxes: defaultBoxes() });
    const view = render(() => <Harness tasks={stackedRows()} />);
    await waitFor(() => expect(currentLane(view.container)).toBe("attention"));
    const trigger = await openJumpMenu(view.container);
    expect(trigger.getAttribute("aria-haspopup")).toBe("menu");
    expect(trigger.getAttribute("aria-expanded")).toBe("true");
    const items = [...document.querySelectorAll<HTMLButtonElement>("[data-lane-jump]")];
    expect(items.map((item) => item.dataset.laneJump)).toEqual([
      "attention",
      "doing",
      "todo",
      "done",
    ]);
    expect(items.map((item) => item.textContent)).toEqual([
      "Needs attention1",
      "In progress1",
      "To start1",
      "Completed1",
    ]);
    expect(items[0]?.getAttribute("aria-current")).toBe("page");
    expect(items[0]?.querySelector('use[href$="i-check"]')).toBeTruthy();
    for (const item of items.slice(1)) expect(item.hasAttribute("aria-current")).toBe(false);
    expect(view.container.querySelectorAll(".board-lanes__jump-control")).toHaveLength(1);
  });

  it("keeps only-canceled work on its auto-expanded summary without a bar or menu", async () => {
    installNarrow();
    installLayout({ width: 700, boxes: { canceled: { top: 0, bottom: 190 } } });
    const view = render(() => <Harness tasks={[task("canceled-1", "canceled")]} />);
    const details = view.container.querySelector<HTMLDetailsElement>("details");
    await waitFor(() => expect(details?.open).toBe(true));
    expect(view.container.querySelectorAll(".board-lanes__lane")).toHaveLength(0);
    expect(view.container.querySelector(".board-lanes__current")).toBeNull();
    expect(view.queryByRole("button", { name: /Jump to group/ })).toBeNull();
    expect(document.querySelector('[role="menu"]')).toBeNull();
    expect(details?.querySelector("summary")?.textContent).toContain("Canceled");
    expect(details?.querySelector("summary")?.textContent).toContain("1");
  });

  it("adds an expanded canceled group to the menu, selects it at scroll end, and jumps back", async () => {
    installNarrow();
    const layout: LayoutState = {
      width: 700,
      boxes: {
        todo: { top: 0, bottom: 180 },
        canceled: { top: 200, bottom: 500 },
      },
    };
    installLayout(layout);
    const scrolling = installScrollIntoView();
    const view = render(() => (
      <Harness tasks={[task("todo-1", "ready"), task("canceled-1", "canceled")]} />
    ));
    const details = view.container.querySelector<HTMLDetailsElement>("details");
    await waitFor(() => expect(details).toBeTruthy());
    expect(view.queryByRole("button", { name: /Jump to group/ })).toBeNull();

    const summary = details?.querySelector<HTMLElement>("summary");
    if (!summary) throw new Error("no canceled summary");
    flush(() => fireEvent.click(summary));
    await waitFor(() => expect(view.queryByRole("button", { name: /Jump to group/ })).toBeTruthy());
    const trigger = await openJumpMenu(view.container);
    expect(
      [...document.querySelectorAll<HTMLButtonElement>("[data-lane-jump]")].map(
        (item) => item.dataset.laneJump,
      ),
    ).toEqual(["todo", "canceled"]);

    const scroller = view.container.querySelector<HTMLElement>("[data-test-scroll]");
    if (!scroller) throw new Error("no test scroller");
    installScrollMetrics(scroller);
    scroller.scrollTop = 600;
    layout.boxes = {
      todo: { top: -500, bottom: -20 },
      canceled: { top: 250, bottom: 650 },
    };
    dispatchScroll(view.container);
    await waitFor(() => expect(currentLane(view.container)).toBe("canceled"));
    expect(
      document.querySelector('[data-lane-jump="canceled"]')?.getAttribute("aria-current"),
    ).toBe("page");

    chooseJump("todo");
    expect(scrolling).toHaveBeenCalledWith({ block: "start", behavior: "smooth" });
    expect(scrolling.mock.contexts[0]).toBe(view.container.querySelector('[data-lane="todo"]'));
    expect(document.activeElement).toBe(trigger);
  });

  it("keeps the jump control usable on a Group Board scrolled into the expanded Canceled group", async () => {
    installNarrow();
    const layout: LayoutState = {
      width: 700,
      boxes: {
        todo: { top: 0, bottom: 180 },
        canceled: { top: 200, bottom: 500 },
      },
    };
    installLayout(layout);
    const scrolling = installScrollIntoView();
    const view = render(() => (
      <Harness tasks={[task("todo-1", "ready"), task("canceled-1", "canceled")]} groupReading />
    ));
    const details = view.container.querySelector<HTMLDetailsElement>("details");
    await waitFor(() => expect(details).toBeTruthy());
    expect(currentLane(view.container)).toBe("todo");

    const summary = details?.querySelector<HTMLElement>("summary");
    if (!summary) throw new Error("no canceled summary");
    flush(() => fireEvent.click(summary));
    await waitFor(() => expect(details?.open).toBe(true));
    expect(
      view.container.querySelector("[data-current] button[aria-haspopup='menu']"),
    ).toBeTruthy();

    const scroller = view.container.querySelector<HTMLElement>("[data-test-scroll]");
    if (!scroller) throw new Error("no test scroller");
    installScrollMetrics(scroller);
    scroller.scrollTop = 600;
    layout.boxes = {
      todo: { top: -500, bottom: -20 },
      canceled: { top: 250, bottom: 650 },
    };
    dispatchScroll(view.container);
    await waitFor(() => expect(currentLane(view.container)).toBe("canceled"));
    const canceledTrigger = jumpControl(view.container);
    expect(canceledTrigger.getAttribute("aria-label")).toContain("Canceled");
    expect(canceledTrigger.getAttribute("aria-label")).toContain("1");
    expect(canceledTrigger.textContent).toContain("Canceled");

    await openJumpMenu(view.container);
    const canceledItem = document.querySelector<HTMLButtonElement>('[data-lane-jump="canceled"]');
    expect(canceledItem?.getAttribute("aria-current")).toBe("page");
    chooseJump("todo");
    expect(scrolling).toHaveBeenCalledWith({ block: "start", behavior: "smooth" });
    expect(scrolling.mock.contexts[0]).toBe(view.container.querySelector('[data-lane="todo"]'));

    layout.boxes = {
      todo: { top: 0, bottom: 180 },
      canceled: { top: 400, bottom: 700 },
    };
    scroller.scrollTop = 0;
    dispatchScroll(view.container);
    await waitFor(() => expect(currentLane(view.container)).toBe("todo"));
    expect(jumpControl(view.container).getAttribute("aria-label")).toContain("To start");
  });

  it("uses the 56px reading line with a half-pixel boundary tolerance", async () => {
    installNarrow();
    const layout: LayoutState = { width: 700, boxes: defaultBoxes() };
    installLayout(layout);
    const view = render(() => <Harness tasks={stackedRows()} />);
    await waitFor(() => expect(currentLane(view.container)).toBe("attention"));

    layout.boxes = {
      attention: { top: -200, bottom: -10 },
      doing: { top: 56.5, bottom: 200 },
      todo: { top: 220, bottom: 350 },
      done: { top: 370, bottom: 500 },
    };
    dispatchScroll(view.container);
    await waitFor(() => expect(currentLane(view.container)).toBe("doing"));

    layout.boxes.doing = { top: 56.6, bottom: 200 };
    dispatchScroll(view.container);
    await waitFor(() => expect(currentLane(view.container)).toBe("attention"));

    layout.boxes.doing = { top: 55.9, bottom: 200 };
    dispatchScroll(view.container);
    await waitFor(() => expect(currentLane(view.container)).toBe("doing"));
  });

  it("uses instant native scrolling for reduced motion and keeps focus on the trigger", async () => {
    installNarrow(true);
    installLayout({ width: 700, boxes: defaultBoxes() });
    const scrolling = installScrollIntoView();
    const view = render(() => <Harness tasks={stackedRows()} />);
    await waitFor(() => expect(currentLane(view.container)).toBe("attention"));
    const trigger = await openJumpMenu(view.container);
    chooseJump("done");
    expect(scrolling).toHaveBeenCalledWith({ block: "start", behavior: "auto" });
    expect(document.activeElement).toBe(trigger);
  });

  it("returns focus to the list when a filter leaves one group and removes the focused menu", async () => {
    installNarrow();
    installLayout({ width: 700, boxes: defaultBoxes() });
    const [rows, setRows] = createSignal(stackedRows());
    const view = render(() => <Harness tasks={rows} />);
    await waitFor(() => expect(currentLane(view.container)).toBe("attention"));
    await openJumpMenu(view.container);
    expect(document.querySelector('[role="menu"]')?.contains(document.activeElement)).toBe(true);

    flush(() => setRows([task("todo-1", "ready")]));
    await waitFor(() => expect(view.queryByRole("button", { name: /Jump to group/ })).toBeNull());
    await waitFor(() =>
      expect(document.activeElement).toBe(view.container.querySelector(".board-lanes")),
    );
    expect(currentLane(view.container)).toBe("todo");
  });

  it("returns focus to the canceled summary when only-canceled work replaces the focused bar", async () => {
    installNarrow();
    installLayout({ width: 700, boxes: defaultBoxes() });
    const [rows, setRows] = createSignal(stackedRows());
    const view = render(() => <Harness tasks={rows} />);
    await waitFor(() => expect(currentLane(view.container)).toBe("attention"));
    jumpControl(view.container).focus();

    flush(() => setRows([task("canceled-1", "canceled")]));
    const summary = view.container.querySelector<HTMLElement>("details summary");
    await waitFor(() => expect(document.activeElement).toBe(summary));
    expect(view.container.querySelector(".board-lanes__current")).toBeNull();
  });

  it("leaves no current bar or menu in a filtered empty state", () => {
    installNarrow();
    const view = render(() => (
      <Harness
        tasks={[task("todo-1", "ready")]}
        initialFilter={{ tags: [], assignee: "bot-gone" }}
      />
    ));
    expect(view.container.querySelector(".empty-state")).toBeTruthy();
    expect(view.container.querySelector(".board-lanes__reading")).toBeNull();
    expect(view.container.querySelector(".board-lanes__current")).toBeNull();
    expect(view.queryByRole("button", { name: /Jump to group/ })).toBeNull();
    expect(document.querySelector('[role="menu"]')).toBeNull();
  });

  it("still restores focus to a returned Task card, or the list when that Task is gone", async () => {
    installNarrow();
    installLayout({ width: 700, boxes: defaultBoxes() });
    const [wanted, setWanted] = createSignal<string | null>(null);
    const restored = vi.fn();
    const view = render(() => (
      <Harness tasks={stackedRows()} restoreFocus={wanted()} onFocusRestored={restored} />
    ));
    await waitFor(() =>
      expect(view.container.querySelectorAll(".board-lanes__card")).toHaveLength(4),
    );

    flush(() => setWanted("todo-1"));
    await waitFor(() =>
      expect(document.activeElement).toBe(view.container.querySelector('[data-task="todo-1"]')),
    );
    expect(restored).toHaveBeenCalledTimes(1);

    flush(() => setWanted(null));
    flush(() => setWanted("gone"));
    await waitFor(() =>
      expect(document.activeElement).toBe(view.container.querySelector(".board-lanes")),
    );
    expect(restored).toHaveBeenCalledTimes(2);
  });
});

describe("BoardTaskLanes quick menu", () => {
  const ownerAccount: Account = {
    id: "u1",
    display_name: "Ada",
    is_admin: false,
    role: "member",
  };
  const readerAccount: Account = {
    id: "u2",
    display_name: "Ben",
    is_admin: false,
    role: "member",
  };

  function boardOf(overrides: Partial<BoardView> = {}): BoardView {
    return {
      board: "board1",
      owner: "u1",
      name: "Launch Board",
      claimants: [],
      tags: [],
      created: "2026-01-01T00:00:00.000Z",
      standalone: true,
      members: [{ member: { kind: "user", id: "u2" }, role: "read" }],
      archived: false,
      ...overrides,
    };
  }

  function commandSpy(
    handler: (name: string, args: Record<string, unknown>) => unknown = () => ({}),
  ): { commands: Commands; calls: Array<[string, Record<string, unknown>]> } {
    const calls: Array<[string, Record<string, unknown>]> = [];
    const command = vi.fn(async (name: string, args: Record<string, unknown>) => {
      calls.push([name, args]);
      return handler(name, args);
    });
    return { commands: { command } as unknown as Commands, calls };
  }

  function renderLanes(options: {
    rows: TaskView[];
    commands: Commands;
    account?: Account;
    board?: BoardView;
    showOpenSource?: boolean;
    sourceOf?: (row: TaskView) => BoardTaskSource | null;
    canOpenSource?: (row: TaskView) => boolean;
    onOpen?: (row: TaskView) => void;
    onEdit?: (row: TaskView) => void;
    onTaskChanged?: (row: TaskView) => void;
    onOpenSource?: (row: TaskView) => void;
  }) {
    const board = options.board ?? boardOf();
    const account = options.account ?? ownerAccount;
    const permissionsOf = (row: TaskView) =>
      taskPermissions({ kind: "board", board, task: row, account });
    const onOpen = options.onOpen ?? vi.fn();
    const onEdit = options.onEdit ?? vi.fn();
    const onTaskChanged = options.onTaskChanged ?? vi.fn();
    const view = render(() => (
      <BoardTaskLanes
        tasks={options.rows}
        titles={titlesFor(options.rows)}
        bots={[]}
        filter={noTaskFilter()}
        onFilterChange={() => {}}
        onOpen={onOpen}
        account={account}
        commands={options.commands}
        permissionsOf={permissionsOf}
        onEdit={onEdit}
        onTaskChanged={onTaskChanged}
        sourceOf={options.sourceOf}
        showOpenSource={options.showOpenSource}
        onOpenSource={options.onOpenSource}
        canOpenSource={options.canOpenSource}
      />
    ));
    return { view, onOpen, onEdit, onTaskChanged };
  }

  function actionIds(): string[] {
    return [...document.querySelectorAll<HTMLButtonElement>("[data-task-menu-action]")].map(
      (item) => item.dataset.taskMenuAction ?? "",
    );
  }

  it("opens the card menu by right-click, keyboard, and the more trigger, trimmed to the reader's permissions", async () => {
    const rows = [
      task("stop-me", "claimed", { active_run: "run-1" }),
      task("reopen-me", "completed"),
      task("retry-me", "failed"),
    ];
    const { commands } = commandSpy();
    const onOpen = vi.fn();
    const onEdit = vi.fn();
    const { view } = renderLanes({ rows, commands, onOpen, onEdit });
    await waitFor(() =>
      expect(view.container.querySelectorAll(".board-lanes__card")).toHaveLength(3),
    );

    // A pointer right-click on the card itself opens at the pointer and blocks
    // the native menu only because the menu has real actions to offer.
    const stopCard = view.container.querySelector<HTMLButtonElement>('[data-task="stop-me"]')!;
    const event = new MouseEvent("contextmenu", {
      bubbles: true,
      cancelable: true,
      button: 2,
      clientX: 40,
      clientY: 60,
    });
    flush(() => stopCard.dispatchEvent(event));
    expect(event.defaultPrevented).toBe(true);
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeTruthy());
    expect(actionIds()).toEqual(["copy-link", "complete", "stop", "open", "edit", "cancel"]);
    expect(document.querySelectorAll('[role="menu"] [role="separator"]')).toHaveLength(2);
    expect(document.querySelector('[data-task-menu-action="set-draft"]')).toBeNull();
    // Choosing Open hands the Task to the dialog and returns focus to the card.
    flush(() => fireEvent.click(document.querySelector('[data-task-menu-action="open"]')!));
    expect(onOpen).toHaveBeenCalledTimes(1);
    expect((onOpen.mock.calls[0]![0] as TaskView).task).toBe("stop-me");
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeNull());
    expect(document.activeElement).toBe(stopCard);

    // Shift+F10 opens the same menu from the keyboard, anchored to the card.
    flush(() => fireEvent.keyDown(stopCard, { key: "F10", shiftKey: true }));
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeTruthy());
    flush(() => fireEvent.click(document.querySelector('[data-task-menu-action="edit"]')!));
    expect(onEdit).toHaveBeenCalledTimes(1);
    expect((onEdit.mock.calls[0]![0] as TaskView).task).toBe("stop-me");
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeNull());

    // Completed work offers Reopen, failed work offers Retry; neither offers
    // the action the Task's state does not allow.
    const reopenTrigger = view.container.querySelector<HTMLButtonElement>(
      '[data-task-menu="reopen-me"]',
    )!;
    expect(reopenTrigger.getAttribute("aria-label")).toBe("Task actions for Title reopen-me");
    flush(() => fireEvent.click(reopenTrigger));
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeTruthy());
    expect(reopenTrigger.getAttribute("aria-expanded")).toBe("true");
    expect(actionIds()).toEqual(["copy-link", "reopen", "open", "edit", "archive"]);
    expect(document.querySelectorAll('[role="menu"] [role="separator"]')).toHaveLength(1);
    // Pressing the trigger again closes its menu.
    flush(() => fireEvent.click(reopenTrigger));
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeNull());

    flush(() => fireEvent.click(view.container.querySelector('[data-task-menu="retry-me"]')!));
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeTruthy());
    expect(actionIds()).toEqual(["copy-link", "complete", "retry", "open", "edit", "cancel"]);
    expect(document.querySelectorAll('[role="menu"] [role="separator"]')).toHaveLength(2);
    expect(document.querySelector('[data-task-menu-action="retry"]')?.textContent).toBe("Retry");
    expect(document.querySelector('[data-task-menu-action="reopen"]')).toBeNull();
  });

  it("lets a read-only card copy its link and open it from the same menu", async () => {
    setSpaceExternalOrigin("https://neha.example");
    const writeText = vi.fn(async (_text: string) => {});
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { writeText },
    });
    const rows = [task("read-only", "ready")];
    const { commands } = commandSpy();
    const { view } = renderLanes({ rows, commands, account: readerAccount });
    await waitFor(() =>
      expect(view.container.querySelector('[data-task="read-only"]')).toBeTruthy(),
    );
    // A readable Task still offers Copy link and Open even without write access.
    expect(view.container.querySelector("[data-task-menu]")).toBeTruthy();
    const card = view.container.querySelector<HTMLButtonElement>('[data-task="read-only"]')!;
    const event = new MouseEvent("contextmenu", {
      bubbles: true,
      cancelable: true,
      button: 2,
    });
    flush(() => card.dispatchEvent(event));
    expect(event.defaultPrevented).toBe(true);
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeTruthy());
    expect(actionIds()).toEqual(["copy-link", "open"]);
    flush(() => fireEvent.click(document.querySelector('[data-task-menu-action="copy-link"]')!));
    await waitFor(() =>
      expect(writeText).toHaveBeenCalledWith(
        "https://neha.example/?chat=board1&thread=m-read-only",
      ),
    );
    await waitFor(() =>
      expect(document.querySelector("[data-chat-receipt]")?.textContent).toBe("Link copied"),
    );
  });

  it("omits the source jump in a Board's own lanes and offers it when the page asks", async () => {
    const rows = [task("board-task", "ready", { group: "board1" })];
    const { commands } = commandSpy();
    const sourceOf = (): BoardTaskSource => ({ icon: "kanban", label: "Launch Board" });
    const hidden = renderLanes({ rows, commands, sourceOf });
    await waitFor(() =>
      expect(hidden.view.container.querySelector(".board-lanes__card")).toBeTruthy(),
    );
    flush(() =>
      fireEvent.contextMenu(hidden.view.container.querySelector('[data-task="board-task"]')!),
    );
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeTruthy());
    expect(document.querySelector('[data-task-menu-action="source"]')).toBeNull();
    cleanup();
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeNull());

    const onOpenSource = vi.fn();
    const shown = renderLanes({ rows, commands, sourceOf, showOpenSource: true, onOpenSource });
    await waitFor(() =>
      expect(shown.view.container.querySelector(".board-lanes__card")).toBeTruthy(),
    );
    flush(() =>
      fireEvent.click(shown.view.container.querySelector('[data-task-menu="board-task"]')!),
    );
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeTruthy());
    const source = document.querySelector<HTMLButtonElement>('[data-task-menu-action="source"]');
    expect(source?.textContent).toContain("View in its Board");
    expect(actionIds()).toEqual(["copy-link", "complete", "open", "source", "edit", "cancel"]);
    expect(document.querySelectorAll('[role="menu"] [role="separator"]')).toHaveLength(2);
    flush(() => fireEvent.click(source!));
    expect(onOpenSource).toHaveBeenCalledTimes(1);
    expect((onOpenSource.mock.calls[0]![0] as TaskView).task).toBe("board-task");
  });

  it("runs stop, reopen, and cancel from the menu, refreshes after each write, and shows a refused action", async () => {
    const rows = [
      task("stop-me", "claimed", { active_run: "run-1" }),
      task("reopen-me", "completed"),
    ];
    let fail: string | null = null;
    const { commands, calls } = commandSpy((name) => {
      if (name === fail) throw new Error("refused");
      return {};
    });
    const onTaskChanged = vi.fn();
    const { view } = renderLanes({ rows, commands, onTaskChanged });
    await waitFor(() =>
      expect(view.container.querySelectorAll("button[data-task]")).toHaveLength(2),
    );

    flush(() => fireEvent.click(view.container.querySelector('[data-task-menu="stop-me"]')!));
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeTruthy());
    flush(() => fireEvent.click(document.querySelector('[data-task-menu-action="stop"]')!));
    await waitFor(() => expect(calls).toEqual([["run_stop", { run: "run-1" }]]));
    await waitFor(() => expect(onTaskChanged).toHaveBeenCalledTimes(1));
    expect((onTaskChanged.mock.calls[0]![0] as TaskView).task).toBe("stop-me");
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeNull());

    flush(() => fireEvent.click(view.container.querySelector('[data-task-menu="reopen-me"]')!));
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeTruthy());
    flush(() => fireEvent.click(document.querySelector('[data-task-menu-action="reopen"]')!));
    await waitFor(() =>
      expect(calls.at(-1)).toEqual(["task_set_state", { task: "reopen-me", state: "in_progress" }]),
    );
    await waitFor(() => expect(onTaskChanged).toHaveBeenCalledTimes(2));
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeNull());

    // Cancel asks in the shared confirmation dialog and writes only after the
    // confirmation, never from the menu item itself.
    flush(() => fireEvent.click(view.container.querySelector('[data-task-menu="stop-me"]')!));
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeTruthy());
    flush(() => fireEvent.click(document.querySelector('[data-task-menu-action="cancel"]')!));
    await waitFor(() => expect(document.querySelector('[role="alertdialog"]')).toBeTruthy());
    expect(document.querySelector('[role="alertdialog"]')?.textContent).toContain(
      "This can't be undone",
    );
    expect(calls.some(([name]) => name === "task_cancel")).toBe(false);
    flush(() =>
      fireEvent.click(document.querySelector('[role="alertdialog"] .dialog__foot .btn--danger')!),
    );
    await waitFor(() => expect(calls.at(-1)).toEqual(["task_cancel", { task: "stop-me" }]));
    await waitFor(() => expect(onTaskChanged).toHaveBeenCalledTimes(3));
    await waitFor(() => expect(document.querySelector('[role="alertdialog"]')).toBeNull());

    // A refused action is never swallowed: the lanes show it in a Banner and
    // the list is not told to reread as if the write had landed.
    fail = "run_stop";
    const changesBefore = onTaskChanged.mock.calls.length;
    flush(() => fireEvent.click(view.container.querySelector('[data-task-menu="stop-me"]')!));
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeTruthy());
    flush(() => fireEvent.click(document.querySelector('[data-task-menu-action="stop"]')!));
    await waitFor(() =>
      expect(view.container.querySelector(".board-lanes__banner")?.textContent).toContain(
        "The Space cannot complete this request.",
      ),
    );
    expect(onTaskChanged).toHaveBeenCalledTimes(changesBefore);
    // The error banner can be dismissed once read.
    const dismiss = view.container.querySelector<HTMLButtonElement>(".board-lanes__banner button");
    expect(dismiss).toBeTruthy();
    flush(() => fireEvent.click(dismiss!));
    expect(view.container.querySelector(".board-lanes__banner")).toBeNull();

    // A refused Cancel shows its error inside the confirmation dialog only,
    // without leaving a second banner behind the dialog.
    fail = "task_cancel";
    flush(() => fireEvent.click(view.container.querySelector('[data-task-menu="stop-me"]')!));
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeTruthy());
    flush(() => fireEvent.click(document.querySelector('[data-task-menu-action="cancel"]')!));
    await waitFor(() => expect(document.querySelector('[role="alertdialog"]')).toBeTruthy());
    flush(() =>
      fireEvent.click(document.querySelector('[role="alertdialog"] .dialog__foot .btn--danger')!),
    );
    await waitFor(() =>
      expect(document.querySelector('[role="alertdialog"]')?.textContent).toContain(
        "The Space cannot complete this request.",
      ),
    );
    expect(view.container.querySelector(".board-lanes__banner")).toBeNull();
    flush(() =>
      fireEvent.click(document.querySelector('[role="alertdialog"] .dialog__foot .btn--quiet')!),
    );
    await waitFor(() => expect(document.querySelector('[role="alertdialog"]')).toBeNull());
  });

  it("marks a Task complete from the menu and confirms first while an active Run exists", async () => {
    const rows = [
      task("idle-complete", "in_progress"),
      task("running-complete", "claimed", { active_run: "run-1" }),
    ];
    const { commands, calls } = commandSpy();
    const onTaskChanged = vi.fn();
    const { view } = renderLanes({ rows, commands, onTaskChanged });
    await waitFor(() =>
      expect(view.container.querySelectorAll(".board-lanes__card")).toHaveLength(2),
    );

    flush(() => fireEvent.click(view.container.querySelector('[data-task-menu="idle-complete"]')!));
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeTruthy());
    flush(() => fireEvent.click(document.querySelector('[data-task-menu-action="complete"]')!));
    await waitFor(() => expect(calls).toEqual([["task_complete", { task: "idle-complete" }]]));
    await waitFor(() => expect(onTaskChanged).toHaveBeenCalledTimes(1));
    expect(document.querySelector('[role="alertdialog"]')).toBeNull();

    flush(() =>
      fireEvent.click(view.container.querySelector('[data-task-menu="running-complete"]')!),
    );
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeTruthy());
    flush(() => fireEvent.click(document.querySelector('[data-task-menu-action="complete"]')!));
    await waitFor(() => expect(document.querySelector('[role="alertdialog"]')).toBeTruthy());
    expect(calls).toHaveLength(1);
    const dialog = document.querySelector<HTMLElement>('[role="alertdialog"]');
    expect(dialog?.textContent).toContain(
      "This task is still in progress. Marking it complete will stop work on it.",
    );
    if (!dialog) throw new Error("no complete confirmation dialog");
    const confirm = within(dialog).getByRole("button", { name: "Mark complete" });
    flush(() => fireEvent.click(confirm));
    await waitFor(() =>
      expect(calls.at(-1)).toEqual(["task_complete", { task: "running-complete" }]),
    );
    await waitFor(() => expect(document.querySelector('[role="alertdialog"]')).toBeNull());
    expect(onTaskChanged).toHaveBeenCalledTimes(2);
  });

  it("closes a card menu when the card itself is clicked or removed while open", async () => {
    const [rows, setRows] = createSignal([task("t1", "claimed", { active_run: "r1" })]);
    const { commands } = commandSpy();
    const onOpen = vi.fn();
    const board = boardOf();
    const view = render(() => (
      <BoardTaskLanes
        tasks={rows()}
        titles={titlesFor(rows())}
        bots={[]}
        filter={noTaskFilter()}
        onFilterChange={() => {}}
        onOpen={onOpen}
        account={ownerAccount}
        commands={commands}
        permissionsOf={(row) =>
          taskPermissions({ kind: "board", board, task: row, account: ownerAccount })
        }
        onEdit={() => {}}
      />
    ));
    const card = view.container.querySelector<HTMLButtonElement>('[data-task="t1"]')!;
    flush(() => fireEvent.contextMenu(card, { clientX: 40, clientY: 50 }));
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeTruthy());
    // Clicking the card itself closes the menu before opening the Task.
    flush(() => fireEvent.click(card));
    expect(onOpen).toHaveBeenCalledTimes(1);
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeNull());

    // Live task removal closes an open menu instead of leaving a stale snapshot.
    flush(() => fireEvent.contextMenu(card, { clientX: 40, clientY: 50 }));
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeTruthy());
    flush(() => setRows([]));
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeNull());
  });
});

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

describe("BoardTaskLanes Group reading variant", () => {
  function installNarrow(): void {
    stubMatchMedia({
      matches: (query) =>
        query.includes("prefers-reduced-motion") ? false : query.includes("max-width: 900px"),
    });
  }

  function installWide(): void {
    stubMatchMedia({
      matches: (query) => (query.includes("prefers-reduced-motion") ? false : false),
    });
  }

  function mockWidth(width: number): void {
    const original = HTMLElement.prototype.getBoundingClientRect;
    vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (
      this: HTMLElement,
    ) {
      const rect = original.call(this);
      if (this.classList?.contains("board-lanes")) {
        return { ...rect, width, height: 900, top: 0, bottom: 900 } as DOMRect;
      }
      return rect;
    });
  }

  function ago(milliseconds: number): string {
    return new Date(Date.now() - milliseconds).toISOString();
  }

  const ownerAccount: Account = {
    id: "u1",
    display_name: "Ada",
    is_admin: false,
    role: "member",
  };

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

  function menuProps() {
    const commands = { command: vi.fn(async () => ({})) } as unknown as Commands;
    const permissionsOf = (row: TaskView) =>
      taskPermissions({ kind: "board", board: boardFixture(), task: row, account: ownerAccount });
    return {
      account: ownerAccount,
      commands,
      permissionsOf,
      onEdit: () => {},
    };
  }

  function cardOf(root: ParentNode, id: string): HTMLButtonElement {
    const card = root.querySelector<HTMLButtonElement>(`[data-task="${id}"]`);
    if (!card) throw new Error(`missing card ${id}`);
    return card;
  }

  function hasText(card: HTMLElement, text: string): boolean {
    return within(card).queryByText(text) !== null;
  }

  it("promotes direct requests first on a narrow board with decision cards and compact quiet rows", async () => {
    installNarrow();
    mockWidth(700);
    const onOpen = vi.fn();
    const rows = [
      task("direct", "in_progress", { title: "Confirm demo time", tags: ["design"] }),
      task("attention", "blocked", {
        title: "Export screenshots",
        state_reason: "Waiting on owner D1–D2",
        tags: ["ops"],
      }),
      task("doing", "claimed", {
        title: "Check usage card",
        claimed_by: "bot-a",
        active_run: "run-1",
        tags: ["design"],
      }),
      task("todo", "ready", {
        title: "Prepare demo",
        assignee: "bot-a",
        created: ago(60 * 60_000),
        tags: ["release"],
      }),
      task("done", "completed", { title: "Fix preview orientation", tags: ["design"] }),
    ];
    const liveMap: Record<string, TaskLiveInfo | null> = {
      doing: { activity: "running" },
    };
    const menu = menuProps();
    const view = render(() => (
      <Harness
        tasks={rows}
        bots={[botOf("bot-a", "Assigned")]}
        requestEntries={{
          direct: [{ id: "a1", kind: "approval", summary: "Use the browser" }],
        }}
        dependentsByTask={{ attention: 2 }}
        liveOf={(row) => liveMap[row.task] ?? null}
        groupReading
        barActions={
          <button type="button" data-test-bar-action>
            Filter
          </button>
        }
        onOpen={onOpen}
        account={menu.account}
        commands={menu.commands}
        permissionsOf={menu.permissionsOf}
        onEdit={menu.onEdit}
      />
    ));
    await waitFor(() => expect(view.container.querySelector("[data-current]")).toBeTruthy());

    expect(
      [...view.container.querySelectorAll<HTMLElement>("[data-lane]")].map(
        (lane) => lane.dataset.lane,
      ),
    ).toEqual(["direct", "attention", "doing", "todo", "done"]);
    expect(cardsIn(view.container, "direct")).toEqual(["direct"]);
    expect(cardsIn(view.container, "attention")).toEqual(["attention"]);
    expect(cardsIn(view.container, "doing")).toEqual(["doing"]);
    expect(cardsIn(view.container, "todo")).toEqual(["todo"]);
    expect(cardsIn(view.container, "done")).toEqual(["done"]);

    // The current-group bar owns the group name and the board actions.
    const current = view.container.querySelector<HTMLElement>("[data-current]");
    expect(current?.querySelector("button[aria-haspopup='menu']")?.textContent).toContain(
      "Waiting on you",
    );
    expect(current?.querySelector("[data-test-bar-action]")).toBeTruthy();

    // The first group is named by the bar, so its heading is only semantic.
    expect(
      [...view.container.querySelectorAll("h2")].filter(
        (heading) => !heading.classList.contains("sr-only"),
      ),
    ).toHaveLength(4);
    const directSection = view.container.querySelector<HTMLElement>('[data-lane="direct"]');
    expect(directSection?.querySelector("button[aria-expanded]")).toBeNull();

    // Even with menu capabilities present, the phone list has no per-row menu:
    // the whole card opens the Thread detail where the task actions live.
    expect(view.container.querySelector("[data-task-menu]")).toBeNull();
    const directCard = cardOf(view.container, "direct");
    expect(directCard.classList.contains("board-lanes__card--decision")).toBe(true);
    expect(directCard.textContent).toContain("Needs approval");
    expect(directCard.textContent).toContain("Use the browser");
    expect(directCard.textContent).toContain("Confirm demo time");
    expect(directCard.querySelector("use")?.getAttribute("href")).toContain("i-shield");
    expect(directCard.getAttribute("aria-label")).toBe(
      "Waiting on you · Needs approval · Use the browser · Confirm demo time",
    );
    expect(hasText(directCard, "Unassigned")).toBe(false);
    expect(hasText(directCard, "design")).toBe(false);
    expect(hasText(directCard, "ops")).toBe(false);
    flush(() => fireEvent.click(directCard));
    expect(onOpen).toHaveBeenCalledWith(expect.objectContaining({ task: "direct" }));

    const attentionCard = cardOf(view.container, "attention");
    expect(attentionCard.textContent).toContain("Blocked");
    expect(attentionCard.textContent).toContain("Waiting on owner D1–D2");
    expect(attentionCard.textContent).toContain("Export screenshots");
    expect(attentionCard.textContent).toContain("Affects 2 Tasks");
    expect(within(attentionCard).getByText("Blocked").parentElement?.className).toContain(
      "board-lanes__cue--danger",
    );
    expect(hasText(attentionCard, "Unassigned")).toBe(false);

    const doingCard = cardOf(view.container, "doing");
    expect(doingCard.classList.contains("board-lanes__card--decision")).toBe(true);
    expect(doingCard.textContent).toContain("Check usage card");
    expect(doingCard.textContent).toContain("Working");
    expect(within(doingCard).getByText("Assigned")).toBeTruthy();
    expect(doingCard.querySelector("[data-task-meta]")).toBeTruthy();
    expect(doingCard.textContent).not.toMatch(/Created|\bago\b/);
    expect(hasText(doingCard, "design")).toBe(false);

    const todoCard = cardOf(view.container, "todo");
    expect(todoCard.classList.contains("board-lanes__card--compact")).toBe(true);
    expect(todoCard.classList.contains("board-lanes__card--decision")).toBe(false);
    expect(todoCard.textContent).toContain("Prepare demo");
    expect(within(todoCard).getByText("Assigned")).toBeTruthy();
    expect(within(todoCard).getByText("Created 1 hr ago")).toBeTruthy();
    // Group-reading per-card attribution is plain text; only the shared lane
    // row carries a Bot avatar.
    expect(todoCard.querySelector("div[aria-hidden='true']")).toBeNull();
    expect(hasText(todoCard, "release")).toBe(false);

    const doneCard = cardOf(view.container, "done");
    expect(doneCard.classList.contains("board-lanes__card--compact")).toBe(true);
    expect(doneCard.textContent).toBe("Fix preview orientation");
    expect(doneCard.querySelector("[data-task-meta]")).toBeNull();
    expect(doneCard.querySelector("div[aria-hidden='true']")).toBeNull();
    expect(hasText(doneCard, "design")).toBe(false);

    // Other groups fold as a whole row and keep their count.
    const attentionFold = view.container.querySelector<HTMLButtonElement>(
      '[data-lane="attention"] button[aria-expanded]',
    );
    if (!attentionFold) throw new Error("no attention fold");
    expect(attentionFold.getAttribute("aria-expanded")).toBe("true");
    flush(() => fireEvent.click(attentionFold));
    expect(attentionFold.getAttribute("aria-expanded")).toBe("false");
    expect(cardsIn(view.container, "attention")).toEqual([]);
    expect(attentionFold.textContent).toContain("1");

    // Jumping to a folded group expands it first.
    const scroll = stubScrollIntoView();
    const jump = view.container.querySelector<HTMLButtonElement>(
      "[data-current] button[aria-haspopup='menu']",
    );
    if (!jump) throw new Error("no jump control");
    flush(() => fireEvent.click(jump));
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeTruthy());
    expect(view.container.querySelector('[role="menu"]')).toBeNull();
    const directItem = document.querySelector<HTMLButtonElement>('[data-lane-jump="direct"]');
    if (!directItem) throw new Error("no direct jump row");
    const directDot = directItem.querySelector<HTMLElement>('[data-reading-dot="direct"]');
    expect(directDot?.getAttribute("class")).toContain("board-lanes__dot");
    expect(directDot?.getAttribute("class")).toContain("board-lanes__dot--waiting");
    const item = document.querySelector<HTMLButtonElement>('[data-lane-jump="attention"]');
    if (!item) throw new Error("no attention jump row");
    flush(() => fireEvent.click(item));
    await waitFor(() => expect(cardsIn(view.container, "attention")).toEqual(["attention"]));
    expect(scroll.mock).toHaveBeenCalledWith({ block: "start", behavior: "smooth" });
  });

  it("shows one request as its main line and summarizes several requests by kind", async () => {
    installNarrow();
    mockWidth(700);
    const rows = [
      task("question", "ready", { title: "Confirm demo time" }),
      task("same", "ready", { title: "Send invitations" }),
      task("blank", "ready", { title: "Blank summary" }),
      task("approval", "blocked", { title: "Send beta invitations" }),
      task("credential", "blocked", { title: "Connect mail" }),
      task("control", "blocked", { title: "Share screen" }),
      task("multi", "blocked", { title: "Prepare beta invitations" }),
      task("mixed", "blocked", { title: "Mixed requests" }),
      task("replies", "blocked", { title: "Two replies" }),
      task("approvals", "blocked", { title: "Two approvals" }),
    ];
    const requestEntries: Record<string, TaskRequestItem[]> = {
      question: [{ id: "q1", kind: "question", summary: "Does Thursday at 10 am work?" }],
      same: [{ id: "q2", kind: "question", summary: "Send invitations" }],
      blank: [{ id: "q3", kind: "question", summary: "   " }],
      approval: [{ id: "a1", kind: "approval", summary: "Allow the invitation email?" }],
      credential: [{ id: "c1", kind: "credential", summary: "Vault entry" }],
      control: [{ id: "t1", kind: "control_request", summary: "Take control of the screen" }],
      multi: [
        { id: "q4", kind: "question", summary: "Which list?" },
        { id: "a2", kind: "approval", summary: "Allow sending email?" },
      ],
      mixed: [
        { id: "q5", kind: "question", summary: "Which?" },
        { id: "c2", kind: "credential", summary: "Sign in" },
      ],
      replies: [
        { id: "q6", kind: "question", summary: "First?" },
        { id: "q7", kind: "question", summary: "Second?" },
      ],
      approvals: [
        { id: "a3", kind: "approval", summary: "First approval?" },
        { id: "a4", kind: "approval", summary: "Second approval?" },
      ],
    };
    const view = render(() => (
      <Harness tasks={rows} requestEntries={requestEntries} groupReading />
    ));
    await waitFor(() =>
      expect(view.container.querySelectorAll("button[data-task]")).toHaveLength(rows.length),
    );

    const question = cardOf(view.container, "question");
    expect(within(question).getByText("Needs a reply")).toBeTruthy();
    expect(question.querySelector("use")?.getAttribute("href")).toContain("i-message");
    expect(question.textContent).toContain("Does Thursday at 10 am work?");
    expect(question.textContent).toContain("Confirm demo time");
    expect(question.getAttribute("aria-label")).toBe(
      "Waiting on you · Needs a reply · Does Thursday at 10 am work? · Confirm demo time",
    );
    expect(question.getAttribute("aria-label")).not.toContain("Waiting on you · Waiting on you");
    expect(hasText(question, "Unassigned")).toBe(false);

    const same = cardOf(view.container, "same");
    expect(same.textContent?.match(/Send invitations/g)).toHaveLength(1);
    expect(same.textContent).toContain("Needs a reply");
    expect(same.getAttribute("aria-label")).toBe(
      "Waiting on you · Needs a reply · Send invitations",
    );

    const blank = cardOf(view.container, "blank");
    expect(blank.textContent?.match(/Blank summary/g)).toHaveLength(1);
    expect(blank.textContent).toContain("Needs a reply");
    expect(blank.getAttribute("aria-label")).toBe("Waiting on you · Needs a reply · Blank summary");

    const approval = cardOf(view.container, "approval");
    expect(within(approval).getByText("Needs approval")).toBeTruthy();
    expect(approval.querySelector("use")?.getAttribute("href")).toContain("i-shield");
    expect(approval.textContent).toContain("Allow the invitation email?");
    expect(approval.getAttribute("aria-label")).toBe(
      "Waiting on you · Needs approval · Allow the invitation email? · Send beta invitations",
    );

    const credential = cardOf(view.container, "credential");
    expect(within(credential).getByText("Credential needed")).toBeTruthy();
    expect(credential.textContent).toContain("Vault entry");

    const control = cardOf(view.container, "control");
    expect(within(control).getByText("Take control requested")).toBeTruthy();

    const multi = cardOf(view.container, "multi");
    expect(within(multi).getByText("1 to answer · 1 to approve")).toBeTruthy();
    expect(multi.querySelector("svg")).toBeNull();
    expect(multi.textContent).not.toContain("Which list?");
    expect(multi.textContent).toContain("Prepare beta invitations");
    expect(multi.getAttribute("aria-label")).toBe(
      "Waiting on you · 1 to answer · 1 to approve · Prepare beta invitations",
    );

    const mixed = cardOf(view.container, "mixed");
    expect(within(mixed).getByText("2 pending")).toBeTruthy();
    expect(mixed.textContent).not.toContain("Which?");
    expect(mixed.textContent).toContain("Mixed requests");

    const replies = cardOf(view.container, "replies");
    expect(within(replies).getByText("2 to answer")).toBeTruthy();
    expect(replies.getAttribute("aria-label")).toBe("Waiting on you · 2 to answer · Two replies");

    const approvals = cardOf(view.container, "approvals");
    expect(within(approvals).getByText("2 to approve")).toBeTruthy();
    expect(approvals.getAttribute("aria-label")).toBe(
      "Waiting on you · 2 to approve · Two approvals",
    );
  });

  it("leads failed and blocked cards with the reason, impact, and a title-only fallback", async () => {
    installNarrow();
    mockWidth(700);
    const rows = [
      task("failed", "failed", {
        title: "Export screenshots",
        state_reason: "Original expired. Upload it again.",
      }),
      task("blocked", "blocked", {
        title: "Collect test results",
        state_reason: "Missing test report.",
      }),
      task("noreason", "failed", { title: "Combine demo files" }),
      task("same", "blocked", { title: "Send report", state_reason: "Send report" }),
      task("zero", "blocked", { title: "Zero dependents", state_reason: "Waiting on files." }),
      task("direct", "in_progress", { title: "Direct with dependents" }),
    ];
    const view = render(() => (
      <Harness
        tasks={rows}
        requestEntries={{
          direct: [{ id: "a1", kind: "approval", summary: "Allow it" }],
        }}
        dependentsByTask={{
          failed: 1,
          blocked: 3,
          noreason: 2,
          same: 4,
          zero: 0,
          direct: 2,
        }}
        groupReading
      />
    ));
    await waitFor(() =>
      expect(view.container.querySelectorAll("button[data-task]")).toHaveLength(rows.length),
    );

    const failed = cardOf(view.container, "failed");
    expect(within(failed).getByText("Failed")).toBeTruthy();
    expect(within(failed).getByText("Failed").parentElement?.className).toContain(
      "board-lanes__cue--danger",
    );
    expect(failed.textContent).toContain("Original expired. Upload it again.");
    expect(failed.textContent).toContain("Export screenshots");
    expect(failed.textContent).toContain("Affects 1 Task");

    const blocked = cardOf(view.container, "blocked");
    expect(within(blocked).getByText("Blocked")).toBeTruthy();
    expect(blocked.textContent).toContain("Missing test report.");
    expect(blocked.textContent).toContain("Affects 3 Tasks");

    const noreason = cardOf(view.container, "noreason");
    expect(within(noreason).getByText("Failed")).toBeTruthy();
    expect(noreason.textContent).toBe("FailedCombine demo filesAffects 2 Tasks");

    const same = cardOf(view.container, "same");
    expect(same.textContent?.match(/Send report/g)).toHaveLength(1);
    expect(same.textContent).toContain("Affects 4 Tasks");

    const zero = cardOf(view.container, "zero");
    expect(zero.textContent).toContain("Waiting on files.");
    expect(zero.textContent).not.toContain("Affects");

    const direct = cardOf(view.container, "direct");
    expect(direct.textContent).toContain("Needs approval");
    expect(direct.textContent).not.toContain("Affects");
  });

  it("shows paused attention cards with the paused label and warning cue", async () => {
    installNarrow();
    mockWidth(700);
    const rows = [
      task("paused", "paused", {
        title: "Wait for the next instruction",
        state_reason: "Stopped by owner",
      }),
      task("blocked", "blocked", {
        title: "Collect test results",
        state_reason: "Missing test report.",
      }),
    ];
    const view = render(() => <Harness tasks={rows} groupReading />);
    await waitFor(() =>
      expect(view.container.querySelectorAll("button[data-task]")).toHaveLength(rows.length),
    );

    expect(cardsIn(view.container, "attention")).toEqual(["paused", "blocked"]);
    const paused = cardOf(view.container, "paused");
    expect(within(paused).getByText("Paused")).toBeTruthy();
    expect(paused.textContent).toContain("Stopped by owner");
    expect(paused.textContent).toContain("Wait for the next instruction");
    expect(paused.textContent).not.toContain("Blocked");
    expect(paused.textContent).not.toContain("Status unavailable");
    expect(within(paused).getByText("Paused").parentElement?.className).toContain(
      "board-lanes__cue--warning",
    );
    expect(paused.querySelector("use")?.getAttribute("href")).toContain("i-pause");
    expect(paused.getAttribute("aria-label")).toBe(
      "Needs attention · Paused · Stopped by owner · Wait for the next instruction",
    );

    const blocked = cardOf(view.container, "blocked");
    expect(within(blocked).getByText("Blocked")).toBeTruthy();
    expect(within(blocked).getByText("Blocked").parentElement?.className).toContain(
      "board-lanes__cue--danger",
    );
  });

  it("keeps doing status on the left and leaves the time slot empty", async () => {
    installNarrow();
    mockWidth(700);
    const rows = [
      task("working", "claimed", { title: "Check usage card", claimed_by: "bot-a" }),
      task("not-running", "in_progress", { title: "Keep reading place", claimed_by: "bot-a" }),
      task("failed", "claimed", { title: "Fix keyboard overlap", claimed_by: "bot-b" }),
      task("missing", "claimed", { title: "Check empty board", claimed_by: "bot-a" }),
      task("grace", "in_progress", { title: "Grace window task", claimed_by: "bot-a" }),
    ];
    const liveMap: Record<string, TaskLiveInfo | null> = {
      working: { activity: "running" },
      "not-running": { activity: "idle", lastActivity: ago(12 * 60_000) },
      failed: { activity: "failed" },
      missing: null,
      grace: { activity: "idle", lastActivity: ago(5 * 60_000) },
    };
    const view = render(() => (
      <Harness
        tasks={rows}
        bots={[botOf("bot-a", "Assigned"), botOf("bot-b", "Worker")]}
        liveOf={(row) => liveMap[row.task] ?? null}
        groupReading
      />
    ));
    await waitFor(() =>
      expect(view.container.querySelectorAll("button[data-task]")).toHaveLength(rows.length),
    );

    const working = cardOf(view.container, "working");
    expect(within(working).getByText("Working")).toBeTruthy();
    expect(within(working).getByText("Assigned")).toBeTruthy();
    expect(working.querySelector("[data-task-meta]")).toBeTruthy();
    expect(working.getAttribute("aria-label")).toBe(
      "In progress · Check usage card · Working · Assigned",
    );

    const notRunning = cardOf(view.container, "not-running");
    expect(within(notRunning).getByText("Not running")).toBeTruthy();
    expect(within(notRunning).getByText("Assigned")).toBeTruthy();
    expect(notRunning.getAttribute("aria-label")).toBe(
      "In progress · Keep reading place · Not running · Assigned",
    );

    const failed = cardOf(view.container, "failed");
    expect(within(failed).getByText("Failed")).toBeTruthy();
    expect(within(failed).getByText("Failed").className).toContain("board-lanes__cue--failed");
    expect(within(failed).getByText("Worker")).toBeTruthy();
    expect(failed.getAttribute("aria-label")).toBe(
      "In progress · Fix keyboard overlap · Failed · Worker",
    );

    // Missing live signal: no visible status, but the non-shared executor row
    // stays visible and only this case announces the unavailable status.
    const missing = cardOf(view.container, "missing");
    expect(missing.textContent).toBe("Check empty boardAssigned");
    expect(missing.querySelector("[data-task-meta]")).toBeTruthy();
    expect(missing.getAttribute("aria-label")).toBe(
      "In progress · Check empty board · Status unavailable · Assigned",
    );

    // Idle inside the ten-minute grace period and waiting are not missing
    // signals: no "Status unavailable" and no "Not running".
    const grace = cardOf(view.container, "grace");
    expect(grace.textContent).toBe("Grace window taskAssigned");
    expect(grace.querySelector("[data-task-meta]")).toBeTruthy();
    expect(grace.getAttribute("aria-label")).toBe("In progress · Grace window task · Assigned");
    expect(grace.getAttribute("aria-label")).not.toContain("Status unavailable");
    expect(grace.textContent).not.toContain("Not running");

    for (const card of view.container.querySelectorAll<HTMLButtonElement>("button[data-task]")) {
      expect(card.textContent).not.toMatch(/Created|\bago\b|\b\d+\s*(?:m|min|hr|h)\b/);
    }
  });

  it("renders To start rows with assignment or prerequisite and a created age", async () => {
    installNarrow();
    mockWidth(700);
    const rows = [
      task("assigned", "ready", {
        title: "Prepare demo",
        assignee: "bot-a",
        created: ago(60 * 60_000),
      }),
      task("unassigned", "ready", {
        title: "Collect feedback",
        created: ago(2 * 60 * 60_000),
      }),
      task("dep-one", "waiting", { title: "Check loading time", needs: ["assigned"] }),
      task("dep-many", "waiting", {
        title: "Review invite",
        needs: ["assigned", "unassigned"],
      }),
      task("dep-unknown", "waiting", { title: "Wait on hidden", needs: ["gone"] }),
      task("future", "ready", {
        title: "Future task",
        created: new Date(Date.now() + 60 * 60_000).toISOString(),
      }),
      task("just", "ready", { title: "Just now", created: ago(10_000) }),
      task("minutes", "ready", { title: "Five minutes", created: ago(5 * 60_000) }),
      task("one-day", "ready", { title: "One day", created: ago(25 * 60 * 60_000) }),
      task("three-days", "ready", { title: "Three days", created: ago(73 * 60 * 60_000) }),
      task("invalid", "ready", { title: "Invalid time", created: "not-a-date" }),
    ];
    const view = render(() => (
      <Harness
        tasks={rows}
        bots={[botOf("bot-a", "Assigned")]}
        requestEntries={{ gone: [{ id: "stale", kind: "question", summary: "Stale?" }] }}
        groupReading
      />
    ));
    await waitFor(() =>
      expect(view.container.querySelectorAll("button[data-task]")).toHaveLength(rows.length),
    );

    const todoSection = view.container.querySelector<HTMLElement>('[data-lane="todo"]');
    expect(within(todoSection!).queryByText(/Assigned to/)).toBeNull();
    expect(todoSection?.querySelector("div[aria-hidden='true']")).toBeNull();

    const assigned = cardOf(view.container, "assigned");
    expect(assigned.classList.contains("board-lanes__card--compact")).toBe(true);
    expect(within(assigned).getByText("Assigned")).toBeTruthy();
    expect(within(assigned).getByText("Created 1 hr ago")).toBeTruthy();
    expect(assigned.querySelector("div[aria-hidden='true']")).toBeNull();

    const unassigned = cardOf(view.container, "unassigned");
    expect(within(unassigned).getByText("Unassigned")).toBeTruthy();
    expect(within(unassigned).getByText("Created 2 hr ago")).toBeTruthy();

    const depOne = cardOf(view.container, "dep-one");
    expect(within(depOne).getByText("Waiting for Prepare demo")).toBeTruthy();
    expect(hasText(depOne, "Assigned")).toBe(false);
    expect(depOne.textContent).not.toContain("Created");

    const depMany = cardOf(view.container, "dep-many");
    expect(within(depMany).getByText("Waiting on 2 prerequisites")).toBeTruthy();
    expect(depMany.textContent).not.toContain("Created");

    const depUnknown = cardOf(view.container, "dep-unknown");
    expect(within(depUnknown).getByText("Waiting on prerequisites")).toBeTruthy();
    expect(depUnknown.textContent).not.toContain("Created");

    const future = cardOf(view.container, "future");
    expect(within(future).getByText("Unassigned")).toBeTruthy();
    expect(future.textContent).not.toContain("Created");

    const just = cardOf(view.container, "just");
    expect(within(just).getByText("Just created")).toBeTruthy();

    const minutes = cardOf(view.container, "minutes");
    expect(within(minutes).getByText("Created 5 min ago")).toBeTruthy();

    const oneDay = cardOf(view.container, "one-day");
    expect(within(oneDay).getByText("Created 1 day ago")).toBeTruthy();

    const threeDays = cardOf(view.container, "three-days");
    expect(within(threeDays).getByText("Created 3 days ago")).toBeTruthy();

    const invalid = cardOf(view.container, "invalid");
    expect(within(invalid).getByText("Unassigned")).toBeTruthy();
    expect(invalid.textContent).not.toContain("Created");
  });

  it("shares one attribution row only for a doing lane assigned to the same known Bot", async () => {
    installNarrow();
    mockWidth(700);
    const rows = [
      task("do1", "claimed", {
        title: "One",
        assignee: "bot-a",
        claimed_by: "bot-a",
      }),
      task("do2", "claimed", {
        title: "Two",
        assignee: "bot-a",
        claimed_by: "bot-a",
      }),
      task("do3", "claimed", {
        title: "Three",
        assignee: "bot-a",
        claimed_by: null,
      }),
    ];
    const view = render(() => (
      <Harness
        tasks={rows}
        bots={[botOf("bot-a", "Assigned")]}
        liveOf={(row) => (row.task === "do3" ? null : { activity: "running" as const })}
        groupReading
      />
    ));
    await waitFor(() =>
      expect(view.container.querySelectorAll("button[data-task]")).toHaveLength(rows.length),
    );

    const doingSection = view.container.querySelector<HTMLElement>('[data-lane="doing"]');
    expect(within(doingSection!).getByText("Assigned to Assigned")).toBeTruthy();
    expect(doingSection?.querySelector("div[aria-hidden='true']")).toBeTruthy();
    expect(within(doingSection!).queryAllByText(/Assigned to/)).toHaveLength(1);
    expect(doingSection?.querySelector("[data-task-meta]")).toBeTruthy();

    const do1 = cardOf(view.container, "do1");
    expect(do1.textContent).toBe("OneWorking");
    expect(do1.getAttribute("aria-label")).toBe("In progress · One · Working · Assigned");
    const do3 = cardOf(view.container, "do3");
    expect(do3.textContent).toBe("Three");
    expect(do3.querySelector("[data-task-meta]")).toBeNull();
    expect(do3.getAttribute("aria-label")).toBe(
      "In progress · Three · Status unavailable · Assigned",
    );

    cleanup();
    const todo = render(() => (
      <Harness
        tasks={[
          task("todo1", "ready", { title: "Todo one", assignee: "bot-b" }),
          task("todo2", "ready", { title: "Todo two", assignee: "bot-b" }),
        ]}
        bots={[botOf("bot-b", "Worker")]}
        groupReading
      />
    ));
    await waitFor(() =>
      expect(todo.container.querySelectorAll("button[data-task]")).toHaveLength(2),
    );
    const todoSection = todo.container.querySelector<HTMLElement>('[data-lane="todo"]');
    expect(within(todoSection!).queryByText(/Assigned to/)).toBeNull();
    expect(within(cardOf(todo.container, "todo1")).getByText("Worker")).toBeTruthy();
    expect(within(cardOf(todo.container, "todo2")).getByText("Worker")).toBeTruthy();

    cleanup();
    const unassigned = render(() => (
      <Harness
        tasks={[
          task("u1", "claimed", { title: "Unassigned one" }),
          task("u2", "claimed", { title: "Unassigned two" }),
        ]}
        liveOf={() => ({ activity: "running" })}
        groupReading
      />
    ));
    await waitFor(() =>
      expect(unassigned.container.querySelectorAll("button[data-task]")).toHaveLength(2),
    );
    expect(within(unassigned.container).queryByText(/Assigned to/)).toBeNull();
    expect(within(cardOf(unassigned.container, "u1")).getByText("Unassigned")).toBeTruthy();

    cleanup();
    const deleted = render(() => (
      <Harness
        tasks={[
          task("d1", "claimed", {
            title: "Deleted one",
            assignee: "bot-gone",
            claimed_by: "bot-gone",
          }),
          task("d2", "claimed", {
            title: "Deleted two",
            assignee: "bot-gone",
            claimed_by: "bot-gone",
          }),
        ]}
        deletedBots={[{ bot: "bot-gone", name: "Gone" }]}
        liveOf={() => ({ activity: "running" })}
        groupReading
      />
    ));
    await waitFor(() =>
      expect(deleted.container.querySelectorAll("button[data-task]")).toHaveLength(2),
    );
    expect(within(deleted.container).queryByText(/Assigned to/)).toBeNull();
    expect(within(cardOf(deleted.container, "d1")).getByText("Gone (deleted)")).toBeTruthy();

    cleanup();
    const unknown = render(() => (
      <Harness
        tasks={[
          task("k1", "claimed", {
            title: "Unknown one",
            assignee: "bot-missing",
            claimed_by: "bot-missing",
          }),
          task("k2", "claimed", {
            title: "Unknown two",
            assignee: "bot-missing",
            claimed_by: "bot-missing",
          }),
        ]}
        liveOf={() => ({ activity: "running" })}
        groupReading
      />
    ));
    await waitFor(() =>
      expect(unknown.container.querySelectorAll("button[data-task]")).toHaveLength(2),
    );
    expect(within(unknown.container).queryByText(/Assigned to/)).toBeNull();
    expect(within(cardOf(unknown.container, "k1")).getByText("Bot unavailable")).toBeTruthy();

    cleanup();
    const conflicting = render(() => (
      <Harness
        tasks={[
          task("c1", "claimed", {
            title: "Conflict one",
            assignee: "bot-a",
            claimed_by: "bot-a",
          }),
          task("c2", "claimed", {
            title: "Conflict two",
            assignee: "bot-a",
            claimed_by: "bot-b",
          }),
        ]}
        bots={[botOf("bot-a", "Assigned"), botOf("bot-b", "Worker")]}
        liveOf={() => ({ activity: "running" })}
        groupReading
      />
    ));
    await waitFor(() =>
      expect(conflicting.container.querySelectorAll("button[data-task]")).toHaveLength(2),
    );
    expect(within(conflicting.container).queryByText(/Assigned to/)).toBeNull();
    expect(within(cardOf(conflicting.container, "c1")).getByText("Assigned")).toBeTruthy();
    expect(within(cardOf(conflicting.container, "c2")).getByText("Worker")).toBeTruthy();

    cleanup();
    const otherLanes = render(() => (
      <Harness
        tasks={[
          task("direct-a", "in_progress", { title: "Direct A", assignee: "bot-a" }),
          task("direct-b", "in_progress", { title: "Direct B", assignee: "bot-a" }),
          task("attention-a", "blocked", {
            title: "Attention A",
            assignee: "bot-a",
            state_reason: "Blocked A",
          }),
          task("attention-b", "blocked", {
            title: "Attention B",
            assignee: "bot-a",
            state_reason: "Blocked B",
          }),
          task("done-a", "completed", { title: "Done A", assignee: "bot-a" }),
          task("done-b", "completed", { title: "Done B", assignee: "bot-a" }),
        ]}
        requestEntries={{
          "direct-a": [{ id: "q1", kind: "question", summary: "First question?" }],
          "direct-b": [{ id: "q2", kind: "question", summary: "Second question?" }],
        }}
        bots={[botOf("bot-a", "Assigned")]}
        groupReading
      />
    ));
    await waitFor(() =>
      expect(otherLanes.container.querySelectorAll("button[data-task]")).toHaveLength(6),
    );
    expect(within(otherLanes.container).queryByText(/Assigned to/)).toBeNull();
  });

  it("renders Completed and Canceled as compact title-only rows", async () => {
    installNarrow();
    mockWidth(700);
    const rows = [
      task("done1", "completed", {
        title: "Fix preview orientation",
        tags: ["design"],
        claimed_by: "bot-a",
      }),
      task("done2", "completed", { title: "Archive rollout plan" }),
      task("gone", "canceled", { title: "Old plan" }),
    ];
    const view = render(() => (
      <Harness tasks={rows} bots={[botOf("bot-a", "Assigned")]} groupReading />
    ));
    await waitFor(() =>
      expect(view.container.querySelectorAll("button[data-task]")).toHaveLength(rows.length),
    );

    for (const id of ["done1", "done2", "gone"]) {
      const card = cardOf(view.container, id);
      expect(card.classList.contains("board-lanes__card--compact")).toBe(true);
      expect(card.querySelector("[data-task-meta]")).toBeNull();
      expect(card.querySelector("div[aria-hidden='true']")).toBeNull();
      expect(card.textContent).not.toContain("Created");
      expect(hasText(card, "design")).toBe(false);
    }
    expect(cardOf(view.container, "done1").textContent).toBe("Fix preview orientation");
    expect(cardOf(view.container, "gone").textContent).toBe("Old plan");
    expect(cardOf(view.container, "gone").getAttribute("aria-label")).toBe("Canceled · Old plan");
  });

  it("shows matched tag chips only when several tags filter the Board", async () => {
    installNarrow();
    mockWidth(700);
    const rows = [
      task("three", "claimed", {
        title: "Three tags",
        tags: ["ui", "chat", "design", "extra"],
        claimed_by: "bot-a",
      }),
      task("two", "claimed", {
        title: "Two tags",
        tags: ["design", "chat"],
        claimed_by: "bot-a",
      }),
      task("one", "claimed", {
        title: "One tag",
        tags: ["chat"],
        claimed_by: "bot-a",
      }),
      task("todo-three", "ready", {
        title: "Todo tags",
        tags: ["ui", "chat", "design"],
        created: ago(60 * 60_000),
      }),
      task("done-two", "completed", {
        title: "Done tags",
        tags: ["design", "chat"],
      }),
      task("canceled-one", "canceled", {
        title: "Canceled tag",
        tags: ["chat"],
      }),
    ];
    const liveOf = () => ({ activity: "running" as const });

    const none = render(() => <Harness tasks={rows} liveOf={liveOf} groupReading />);
    await waitFor(() =>
      expect(none.container.querySelectorAll("button[data-task]")).toHaveLength(rows.length),
    );
    for (const id of ["three", "two", "one", "todo-three", "done-two", "canceled-one"]) {
      const card = cardOf(none.container, id);
      expect(hasText(card, "chat")).toBe(false);
      expect(hasText(card, "design")).toBe(false);
      expect(hasText(card, "ui")).toBe(false);
    }
    cleanup();

    const single = render(() => (
      <Harness
        tasks={rows}
        liveOf={liveOf}
        groupReading
        initialFilter={{ tags: ["chat"], assignee: null }}
      />
    ));
    await waitFor(() =>
      expect(single.container.querySelectorAll("button[data-task]")).toHaveLength(rows.length),
    );
    for (const id of ["three", "two", "one", "todo-three", "done-two", "canceled-one"]) {
      expect(hasText(cardOf(single.container, id), "chat")).toBe(false);
    }
    cleanup();

    const multi = render(() => (
      <Harness
        tasks={rows}
        liveOf={liveOf}
        groupReading
        initialFilter={{ tags: ["chat", "design", "ui"], assignee: null }}
      />
    ));
    await waitFor(() =>
      expect(multi.container.querySelectorAll("button[data-task]")).toHaveLength(rows.length),
    );

    const three = cardOf(multi.container, "three");
    expect(within(three).getByText("chat")).toBeTruthy();
    expect(within(three).getByText("design")).toBeTruthy();
    expect(within(three).getByText("+1")).toBeTruthy();
    expect(three.querySelectorAll("button")).toHaveLength(0);
    expect(three.textContent?.indexOf("chat")).toBeLessThan(
      three.textContent?.indexOf("design") ?? -1,
    );
    expect(three.getAttribute("aria-label")).toContain("chat · design · ui");

    const two = cardOf(multi.container, "two");
    expect(within(two).getByText("chat")).toBeTruthy();
    expect(within(two).getByText("design")).toBeTruthy();
    expect(hasText(two, "+1")).toBe(false);

    const one = cardOf(multi.container, "one");
    expect(within(one).getByText("chat")).toBeTruthy();
    expect(hasText(one, "design")).toBe(false);

    const todoThree = cardOf(multi.container, "todo-three");
    expect(todoThree.classList.contains("board-lanes__card--compact")).toBe(true);
    expect(within(todoThree).getByText("chat")).toBeTruthy();
    expect(within(todoThree).getByText("design")).toBeTruthy();
    expect(within(todoThree).getByText("+1")).toBeTruthy();

    const doneTwo = cardOf(multi.container, "done-two");
    expect(doneTwo.classList.contains("board-lanes__card--compact")).toBe(true);
    expect(within(doneTwo).getByText("chat")).toBeTruthy();
    expect(within(doneTwo).getByText("design")).toBeTruthy();

    const canceledOne = cardOf(multi.container, "canceled-one");
    expect(canceledOne.classList.contains("board-lanes__card--compact")).toBe(true);
    expect(within(canceledOne).getByText("chat")).toBeTruthy();
  });

  it("keeps four wide columns with decision work cards, compact history, direct requests, and the card menu sibling", async () => {
    installWide();
    mockWidth(900);
    const rows = [
      task("direct", "in_progress", { title: "Confirm demo time", tags: ["design"] }),
      task("attention", "blocked", {
        title: "Export screenshots",
        state_reason: "Waiting on owner D1–D2",
        tags: ["ops"],
      }),
      task("doing", "claimed", {
        title: "Check usage card",
        claimed_by: "bot-a",
        active_run: "run-1",
        tags: ["design"],
      }),
      task("todo", "ready", { title: "Prepare demo", tags: ["release"] }),
      task("done", "completed", { title: "Fix preview orientation", tags: ["design"] }),
    ];
    const menu = menuProps();
    const view = render(() => (
      <Harness
        tasks={rows}
        bots={[botOf("bot-a", "Assigned")]}
        requestEntries={{
          direct: [{ id: "a1", kind: "approval", summary: "Use the browser" }],
        }}
        liveOf={(row) => (row.task === "doing" ? { activity: "running" } : { activity: "idle" })}
        groupReading
        barActions={
          <button type="button" data-test-bar-action>
            Filter
          </button>
        }
        account={menu.account}
        commands={menu.commands}
        permissionsOf={menu.permissionsOf}
        onEdit={menu.onEdit}
      />
    ));
    await waitFor(() => expect(view.container.querySelector("[data-group-bar]")).toBeTruthy());
    expect(
      [...view.container.querySelectorAll<HTMLElement>("[data-lane]")].map(
        (lane) => lane.dataset.lane,
      ),
    ).toEqual(["todo", "doing", "attention", "done"]);
    expect(view.container.querySelector("[data-current]")).toBeNull();
    expect(view.container.querySelector("[data-group-bar] [data-test-bar-action]")).toBeTruthy();
    expect(view.container.querySelector("[data-group-bar]")?.textContent).toContain("Tasks");
    expect(view.container.querySelector("[data-group-bar]")?.textContent).toContain("5");

    // The direct request is promoted to the top of the Needs attention column,
    // never into a fifth column, and keeps its Task once.
    expect(cardsIn(view.container, "attention")).toEqual(["direct", "attention"]);
    expect(cardsIn(view.container, "doing")).toEqual(["doing"]);
    expect(view.container.querySelectorAll('[data-task="direct"]')).toHaveLength(1);
    const attentionHeadings = [
      ...view.container.querySelectorAll<HTMLElement>('[data-lane="attention"] h2'),
    ];
    expect(attentionHeadings.map((heading) => heading.getAttribute("aria-label"))).toEqual([
      "Waiting on you 1",
      "Needs attention 1",
    ]);

    const directCard = cardOf(view.container, "direct");
    expect(directCard.classList.contains("board-lanes__card--decision")).toBe(true);
    expect(directCard.textContent).toContain("Needs approval");
    expect(directCard.textContent).toContain("Use the browser");
    expect(directCard.textContent).toContain("Confirm demo time");
    // Wide columns keep the TaskCardMenu as a sibling trigger.
    expect(view.container.querySelectorAll("[data-task-menu]").length).toBeGreaterThan(0);

    const workCard = cardOf(view.container, "doing");
    expect(workCard.classList.contains("board-lanes__card--decision")).toBe(true);
    expect(workCard.querySelector("[data-task-meta]")).toBeTruthy();
    expect(workCard.textContent).toContain("Assigned");
    expect(workCard.textContent).toContain("Working");
    expect(hasText(workCard, "design")).toBe(false);

    const todoCard = cardOf(view.container, "todo");
    expect(todoCard.classList.contains("board-lanes__card--compact")).toBe(true);
    expect(hasText(todoCard, "release")).toBe(false);

    const doneCard = cardOf(view.container, "done");
    expect(doneCard.classList.contains("board-lanes__card--compact")).toBe(true);
    expect(doneCard.querySelector("[data-task-meta]")).toBeNull();
    expect(doneCard.textContent).toBe("Fix preview orientation");
  });

  it("omits an empty attention heading when the column holds only direct requests", async () => {
    installWide();
    mockWidth(900);
    const view = render(() => (
      <Harness
        tasks={[task("direct", "ready"), task("done", "completed")]}
        requestEntries={{ direct: [{ id: "a1", kind: "question", summary: "Pick one" }] }}
        groupReading
      />
    ));
    await waitFor(() => expect(view.container.querySelector("[data-group-bar]")).toBeTruthy());
    expect(cardsIn(view.container, "attention")).toEqual(["direct"]);
    const attentionHeadings = [
      ...view.container.querySelectorAll<HTMLElement>('[data-lane="attention"] h2'),
    ];
    expect(attentionHeadings).toHaveLength(1);
    expect(attentionHeadings[0]?.getAttribute("aria-label")).toBe("Waiting on you 1");
  });

  it("keeps a blank Group Board to its single create action and text archive entry", async () => {
    installNarrow();
    mockWidth(700);
    const onCreateTask = vi.fn();
    const onLoadArchived = vi.fn();
    const view = render(() => (
      <Harness
        tasks={[]}
        groupReading
        onCreateTask={onCreateTask}
        onLoadArchived={onLoadArchived}
        barActions={
          <button type="button" data-test-bar-action>
            Filter
          </button>
        }
      />
    ));
    await waitFor(() => expect(view.getByText("No Tasks yet.")).toBeTruthy());
    expect(
      view.container.querySelector(".board-lanes")?.classList.contains("board-lanes--empty"),
    ).toBe(true);
    expect(view.container.querySelector("[data-current]")).toBeNull();
    expect(view.container.querySelector("[data-group-bar]")).toBeNull();
    expect(view.container.querySelector("[data-test-bar-action]")).toBeNull();
    expect(view.queryByRole("button", { name: /Jump to group/ })).toBeNull();
    expect(view.container.textContent).toContain("No Tasks yet.");
    const creates = view.getAllByRole("button", { name: "New Task" });
    expect(creates).toHaveLength(1);
    const archives = view.getAllByRole("button", { name: "View archived" });
    expect(archives).toHaveLength(1);
    flush(() => fireEvent.click(creates[0]!));
    expect(onCreateTask).toHaveBeenCalledTimes(1);
  });

  it("keeps bar actions and a static Canceled label when only canceled tasks match the filter", async () => {
    installNarrow();
    mockWidth(700);
    const view = render(() => (
      <Harness
        tasks={[
          task("todo", "ready", { tags: ["active"] }),
          task("gone", "canceled", { tags: ["archived"] }),
        ]}
        initialFilter={{ tags: ["archived"], assignee: null }}
        groupReading
        barActions={
          <button type="button" data-test-bar-action>
            Filter
          </button>
        }
      />
    ));
    await waitFor(() => expect(view.container.querySelector("[data-current]")).toBeTruthy());
    const current = view.container.querySelector<HTMLElement>("[data-current]");
    expect(current?.querySelector("[data-test-bar-action]")).toBeTruthy();
    expect(current?.textContent).toContain("Canceled");
    expect(view.container.querySelector('[data-task="gone"]')).toBeTruthy();
  });

  it("keeps wide bar actions off an empty Group Board and never collapses it to sparse", async () => {
    installWide();
    mockWidth(900);
    const onCreateTask = vi.fn();
    const onLoadArchived = vi.fn();
    const empty = render(() => (
      <Harness
        tasks={[]}
        groupReading
        onCreateTask={onCreateTask}
        onLoadArchived={onLoadArchived}
        barActions={
          <button type="button" data-test-bar-action>
            Filter
          </button>
        }
      />
    ));
    await waitFor(() => expect(empty.getByText("No Tasks yet.")).toBeTruthy());
    expect(empty.container.querySelector("[data-group-bar]")).toBeNull();
    expect(empty.container.querySelector("[data-test-bar-action]")).toBeNull();
    expect(empty.queryByRole("button", { name: /Jump to group/ })).toBeNull();
    expect(empty.getAllByRole("button", { name: "New Task" })).toHaveLength(1);
    expect(empty.getAllByRole("button", { name: "View archived" })).toHaveLength(1);
    empty.unmount();

    const single = render(() => (
      <Harness
        tasks={[task("only", "ready")]}
        groupReading
        barActions={
          <button type="button" data-test-bar-action>
            Filter
          </button>
        }
      />
    ));
    await waitFor(() => expect(single.container.querySelector("[data-group-bar]")).toBeTruthy());
    expect(single.container.querySelector("[data-group-bar] [data-test-bar-action]")).toBeTruthy();
    expect(single.container.querySelector("[class~='board-lanes--sparse']")).toBeNull();
  });

  it("renders the clearable filter summary under the Group Board bar", async () => {
    installWide();
    mockWidth(900);
    const view = render(() => (
      <Harness
        tasks={[
          task("direct", "in_progress", { tags: ["design"] }),
          task("attention", "blocked", { state_reason: "Waiting on owner D1–D2", tags: ["ops"] }),
          task("doing", "claimed", { claimed_by: "bot-a", tags: ["design"] }),
          task("todo", "ready", { tags: ["release"] }),
          task("done", "completed", { tags: ["design"] }),
        ]}
        groupReading
        filterInfo={
          <button type="button" data-test-filter-info>
            design
          </button>
        }
      />
    ));
    await waitFor(() => expect(view.container.querySelector("[data-group-bar]")).toBeTruthy());
    expect(view.container.querySelector("[data-test-filter-info]")).toBeTruthy();
  });

  it("restores the Board scroll and finds a visible neighbour by thread id after a task leaves", async () => {
    installNarrow();
    mockWidth(700);
    const [rows, setRows] = createSignal([
      task("a", "ready"),
      task("b", "ready"),
      task("c", "ready"),
    ]);
    const [restore, setRestore] = createSignal<string | null>(null);
    const view = render(() => <Harness tasks={rows()} groupReading restoreFocus={restore()} />);
    await waitFor(() => expect(view.container.querySelectorAll("[data-task]")).toHaveLength(3));
    const scroller = view.container.querySelector<HTMLElement>("[data-test-scroll]")!;
    scroller.scrollTop = 180;
    flush(() => fireEvent.click(view.container.querySelector('[data-task="b"]')!));
    flush(() => setRows([task("a", "ready"), task("c", "ready")]));
    flush(() => setRestore("m-b"));
    await waitFor(() => expect(document.activeElement?.getAttribute("data-task")).toBe("a"));
    expect(scroller.scrollTop).toBe(180);
  });

  it("skips a folded Canceled neighbour when restoring focus", async () => {
    installNarrow();
    mockWidth(700);
    const [rows, setRows] = createSignal([
      task("a", "ready"),
      task("b", "ready"),
      task("c", "canceled"),
    ]);
    const [restore, setRestore] = createSignal<string | null>(null);
    const view = render(() => <Harness tasks={rows()} groupReading restoreFocus={restore()} />);
    await waitFor(() => expect(view.container.querySelectorAll("[data-task]")).toHaveLength(3));
    flush(() => fireEvent.click(view.container.querySelector('[data-task="b"]')!));
    flush(() => setRows([task("a", "ready"), task("c", "canceled")]));
    flush(() => setRestore("m-b"));
    await waitFor(() => expect(document.activeElement?.getAttribute("data-task")).toBe("a"));
  });

  it("returns focus to the nearest visible neighbour when the returned Task changed group", async () => {
    installNarrow();
    mockWidth(700);
    const [rows, setRows] = createSignal([
      task("a", "ready"),
      task("b", "ready"),
      task("c", "ready"),
    ]);
    const [restore, setRestore] = createSignal<string | null>(null);
    const restored = vi.fn();
    const view = render(() => (
      <Harness tasks={rows()} groupReading restoreFocus={restore()} onFocusRestored={restored} />
    ));
    await waitFor(() => expect(view.container.querySelectorAll("[data-task]")).toHaveLength(3));
    flush(() => fireEvent.click(view.container.querySelector('[data-task="b"]')!));
    flush(() => setRows([task("a", "ready"), task("c", "ready")]));
    flush(() => setRestore("b"));
    await waitFor(() => expect(document.activeElement?.getAttribute("data-task")).toBe("a"));
    expect(restored).toHaveBeenCalledTimes(1);
  });

  it("offers archive in the jump menu for a single group and lazy-loads it", async () => {
    installNarrow();
    mockWidth(700);
    const onLoadArchived = vi.fn();
    const archived = task("archived-1", "completed", {
      archived_at: "2026-01-02T00:00:00.000Z",
    });
    const view = render(() => (
      <Harness
        tasks={[task("todo-1", "ready")]}
        archivedTasks={[archived]}
        archivedTasksLoaded
        onLoadArchived={onLoadArchived}
        groupReading
      />
    ));
    await waitFor(() => expect(view.container.querySelector("[data-current]")).toBeTruthy());
    const jump = view.getByRole("button", { name: /^Jump to group ·/ });
    flush(() => fireEvent.click(jump));
    const menu = await waitFor(() => {
      const found = document.querySelector<HTMLElement>('[role="menu"]');
      if (!found) throw new Error("no jump menu");
      return found;
    });
    expect([...menu.querySelectorAll("[data-lane-jump]")]).toHaveLength(1);
    expect(within(menu).getByRole("separator")).toBeTruthy();
    const archive = within(menu).getByRole("menuitem", { name: "View archived" });
    flush(() => fireEvent.click(archive));
    await waitFor(() => expect(onLoadArchived).toHaveBeenCalledTimes(1));
    expect(view.getByRole("heading", { name: "Archived" })).toBeTruthy();
    const back = view.getByRole("button", { name: "Back to Tasks" });
    await waitFor(() => expect(document.activeElement).toBe(back));
    flush(() => fireEvent.click(back));
    await waitFor(() => expect(view.queryByRole("heading", { name: "Archived" })).toBeNull());
    await waitFor(() =>
      expect(document.activeElement).toBe(view.getByRole("button", { name: /Jump to group/ })),
    );
  });

  it("keeps the empty board's View archived text entry and hides the body archive entry", async () => {
    installNarrow();
    mockWidth(700);
    const onLoadArchived = vi.fn();
    const view = render(() => <Harness tasks={[]} groupReading onLoadArchived={onLoadArchived} />);
    await waitFor(() => expect(view.getByText("No Tasks yet.")).toBeTruthy());
    expect(view.container.querySelector("[data-current]")).toBeNull();
    expect(view.container.textContent).toContain("No Tasks yet.");
    expect(view.queryByRole("button", { name: /Jump to group/ })).toBeNull();
    const entries = view.getAllByRole("button", { name: "View archived" });
    expect(entries).toHaveLength(1);
    flush(() => fireEvent.click(entries[0]!));
    await waitFor(() => expect(onLoadArchived).toHaveBeenCalledTimes(1));
    expect(view.getByRole("heading", { name: "Archived" })).toBeTruthy();
    const back = view.getByRole("button", { name: "Back to Tasks" });
    await waitFor(() => expect(document.activeElement).toBe(back));
    flush(() => fireEvent.click(back));
    await waitFor(() => expect(view.queryByRole("heading", { name: "Archived" })).toBeNull());
    await waitFor(() =>
      expect(document.activeElement).toBe(view.getByRole("button", { name: "View archived" })),
    );
  });

  it("puts the jump control and archive in the wide group board bar", async () => {
    installWide();
    mockWidth(900);
    const onLoadArchived = vi.fn();
    const view = render(() => (
      <Harness tasks={[task("todo-1", "ready")]} groupReading onLoadArchived={onLoadArchived} />
    ));
    const bar = await waitFor(() => {
      const found = view.container.querySelector<HTMLElement>("[data-group-bar]");
      if (!found) throw new Error("no group bar");
      return found;
    });
    const jump = within(bar).getByRole("button", { name: "Jump to group" });
    flush(() => fireEvent.click(jump));
    const menu = await waitFor(() => {
      const found = document.querySelector<HTMLElement>('[role="menu"]');
      if (!found) throw new Error("no jump menu");
      return found;
    });
    const archive = within(menu).getByRole("menuitem", { name: "View archived" });
    flush(() => fireEvent.click(archive));
    await waitFor(() => expect(onLoadArchived).toHaveBeenCalledTimes(1));
    expect(view.getByRole("heading", { name: "Archived" })).toBeTruthy();
    const back = view.getByRole("button", { name: "Back to Tasks" });
    await waitFor(() => expect(document.activeElement).toBe(back));
    flush(() => fireEvent.click(back));
    await waitFor(() => expect(view.queryByRole("heading", { name: "Archived" })).toBeNull());
    await waitFor(() =>
      expect(document.activeElement).toBe(view.getByRole("button", { name: /Jump to group/ })),
    );
  });

  it("keeps the wide lane icons without a play glyph", async () => {
    installWide();
    mockWidth(900);
    const view = render(() => (
      <Harness
        tasks={[
          task("doing-1", "claimed", { claimed_by: "bot-a" }),
          task("attention-1", "blocked"),
          task("done-1", "completed"),
        ]}
        bots={[botOf("bot-a", "Assigned")]}
        groupReading
      />
    ));
    await waitFor(() => expect(view.container.querySelector("[data-group-bar]")).toBeTruthy());
    const hrefs = [...view.container.querySelectorAll("[data-lane] h2 use")].map((use) =>
      use.getAttribute("href"),
    );
    expect(hrefs).not.toContain("/sprite.svg#i-play");
    expect(hrefs).toContain("/sprite.svg#i-clock");
    expect(hrefs).toContain("/sprite.svg#i-alert");
    expect(hrefs).toContain("/sprite.svg#i-check");
  });

  it("offers a quiet archive entry when only canceled Tasks remain on a narrow board", async () => {
    installNarrow();
    mockWidth(700);
    const onLoadArchived = vi.fn();
    const view = render(() => (
      <Harness
        tasks={[task("canceled-1", "canceled")]}
        groupReading
        onLoadArchived={onLoadArchived}
      />
    ));
    const details = view.container.querySelector<HTMLDetailsElement>("details");
    await waitFor(() => expect(details?.open).toBe(true));
    expect(view.container.querySelector(".board-lanes__current-visual")).toBeNull();
    expect(view.container.querySelector("[data-current]")?.textContent).toContain("View archived");
    expect(details?.querySelector("summary")?.textContent).toContain("Canceled");
    expect(details?.querySelector("summary")?.textContent).toContain("1");
    expect(view.queryByRole("button", { name: /Jump to group/ })).toBeNull();
    const entry = view.getByRole("button", { name: "View archived" });
    expect(entry.classList.contains("board-lanes__archive-link")).toBe(true);
    flush(() => fireEvent.click(entry));
    await waitFor(() => expect(onLoadArchived).toHaveBeenCalledTimes(1));
    const back = view.getByRole("button", { name: "Back to Tasks" });
    await waitFor(() => expect(document.activeElement).toBe(back));
    flush(() => fireEvent.click(back));
    await waitFor(() => expect(view.queryByRole("heading", { name: "Archived" })).toBeNull());
    await waitFor(() =>
      expect(document.activeElement).toBe(view.getByRole("button", { name: "View archived" })),
    );

    const currentDetails = view.container.querySelector<HTMLDetailsElement>("details");
    const summary = currentDetails?.querySelector<HTMLElement>("summary");
    if (!summary) throw new Error("no canceled summary");
    await waitFor(() => expect(currentDetails?.open).toBe(true));
    flush(() => fireEvent.click(summary));
    await waitFor(() => expect(currentDetails?.open).toBe(false));
    expect(view.getByRole("button", { name: "View archived" })).toBeTruthy();
  });

  it("keeps archive reachable for a wide canceled-only board whether expanded or collapsed", async () => {
    installWide();
    mockWidth(900);
    const onLoadArchived = vi.fn();
    const view = render(() => (
      <Harness
        tasks={[task("canceled-1", "canceled")]}
        groupReading
        onLoadArchived={onLoadArchived}
      />
    ));
    const details = view.container.querySelector<HTMLDetailsElement>("details");
    await waitFor(() => expect(details?.open).toBe(true));
    const bar = view.container.querySelector<HTMLElement>("[data-group-bar]");
    if (!bar) throw new Error("no wide bar");
    const jump = within(bar).getByRole("button", { name: "Jump to group" });
    flush(() => fireEvent.click(jump));
    const menu = await waitFor(() => {
      const found = document.querySelector<HTMLElement>('[role="menu"]');
      if (!found) throw new Error("no jump menu");
      return found;
    });
    expect(
      [...menu.querySelectorAll<HTMLButtonElement>("[data-lane-jump]")].map(
        (item) => item.dataset.laneJump,
      ),
    ).toEqual(["canceled"]);
    flush(() => fireEvent.click(within(menu).getByRole("menuitem", { name: "View archived" })));
    await waitFor(() => expect(onLoadArchived).toHaveBeenCalledTimes(1));
    const back = view.getByRole("button", { name: "Back to Tasks" });
    await waitFor(() => expect(document.activeElement).toBe(back));
    flush(() => fireEvent.click(back));
    await waitFor(() => expect(view.queryByRole("heading", { name: "Archived" })).toBeNull());
    await waitFor(() =>
      expect(document.activeElement).toBe(view.getByRole("button", { name: /Jump to group/ })),
    );

    const currentDetails = view.container.querySelector<HTMLDetailsElement>("details");
    const summary = currentDetails?.querySelector<HTMLElement>("summary");
    if (!summary) throw new Error("no canceled summary");
    await waitFor(() => expect(currentDetails?.open).toBe(true));
    flush(() => fireEvent.click(summary));
    await waitFor(() => expect(currentDetails?.open).toBe(false));
    expect(view.queryByRole("button", { name: /Jump to group/ })).toBeNull();
    const entry = view.getByRole("button", { name: "View archived" });
    flush(() => fireEvent.click(entry));
    await waitFor(() => expect(onLoadArchived).toHaveBeenCalledTimes(2));
    const backAgain = view.getByRole("button", { name: "Back to Tasks" });
    await waitFor(() => expect(document.activeElement).toBe(backAgain));
    flush(() => fireEvent.click(backAgain));
    await waitFor(() =>
      expect(document.activeElement).toBe(view.getByRole("button", { name: "View archived" })),
    );
  });

  it("does not mount a triggerless menu or archive entry without archive access", async () => {
    installNarrow();
    mockWidth(700);
    const view = render(() => <Harness tasks={[task("canceled-1", "canceled")]} groupReading />);
    const details = view.container.querySelector<HTMLDetailsElement>("details");
    await waitFor(() => expect(details?.open).toBe(true));
    expect(view.queryByRole("button", { name: /Jump to group/ })).toBeNull();
    expect(view.queryByRole("button", { name: "View archived" })).toBeNull();
    expect(document.querySelector('[role="menu"]')).toBeNull();
  });

  it("lists a direct request group on the wide board menu without an empty attention item", async () => {
    installWide();
    mockWidth(900);
    const scrolling = stubScrollIntoView();
    const onLoadArchived = vi.fn();
    const view = render(() => (
      <Harness
        tasks={[task("direct", "in_progress")]}
        requestEntries={{ direct: [{ id: "a1", kind: "approval", summary: "Use the browser" }] }}
        groupReading
        onLoadArchived={onLoadArchived}
      />
    ));
    const bar = await waitFor(() => {
      const found = view.container.querySelector<HTMLElement>("[data-group-bar]");
      if (!found) throw new Error("no wide bar");
      return found;
    });
    expect(bar.textContent).not.toContain("Needs attention");
    const jump = within(bar).getByRole("button", { name: "Jump to group" });
    jump.focus();
    flush(() => fireEvent.click(jump));
    const menu = await waitFor(() => {
      const found = document.querySelector<HTMLElement>('[role="menu"]');
      if (!found) throw new Error("no jump menu");
      return found;
    });
    const items = [...menu.querySelectorAll<HTMLButtonElement>("[data-lane-jump]")];
    expect(items.map((item) => item.dataset.laneJump)).toEqual(["direct"]);
    expect(items[0]?.textContent).toContain("Waiting on you");
    expect(items[0]?.textContent).toContain("1");
    expect(menu.textContent).not.toContain("Needs attention");
    expect(within(menu).getByRole("separator")).toBeTruthy();
    expect(within(menu).getAllByRole("menuitem").at(-1)?.textContent).toContain("View archived");
    flush(() => fireEvent.click(items[0]!));
    await waitFor(() => expect(document.activeElement).toBe(cardOf(view.container, "direct")));
    expect(scrolling.mock).toHaveBeenCalledWith({ block: "start", behavior: "smooth" });
    expect((scrolling.targets[0] as HTMLElement | undefined)?.id).toBe("board-lane-direct");
  });

  it("splits direct requests and other attention work into separate wide menu items", async () => {
    installWide();
    mockWidth(900);
    const scrolling = stubScrollIntoView();
    const view = render(() => (
      <Harness
        tasks={[task("direct", "in_progress"), task("attention", "blocked")]}
        requestEntries={{ direct: [{ id: "a1", kind: "approval", summary: "Use the browser" }] }}
        groupReading
      />
    ));
    const bar = await waitFor(() => {
      const found = view.container.querySelector<HTMLElement>("[data-group-bar]");
      if (!found) throw new Error("no wide bar");
      return found;
    });
    expect(
      [...view.container.querySelectorAll<HTMLElement>('[data-lane="attention"] h2')].map(
        (heading) => heading.getAttribute("aria-label"),
      ),
    ).toEqual(["Waiting on you 1", "Needs attention 1"]);
    const jump = within(bar).getByRole("button", { name: "Jump to group" });
    flush(() => fireEvent.click(jump));
    const menu = await waitFor(() => {
      const found = document.querySelector<HTMLElement>('[role="menu"]');
      if (!found) throw new Error("no jump menu");
      return found;
    });
    const items = [...menu.querySelectorAll<HTMLButtonElement>("[data-lane-jump]")];
    expect(items.map((item) => item.dataset.laneJump)).toEqual(["direct", "attention"]);
    expect(items.map((item) => item.textContent)).toEqual(["Waiting on you1", "Needs attention1"]);
    flush(() => fireEvent.click(items[1]!));
    await waitFor(() => expect(document.activeElement).toBe(cardOf(view.container, "attention")));
    expect(scrolling.targets[0]).toBe(view.container.querySelector("#board-lane-attention"));
  });

  it("jumps from the wide menu with the keyboard and focuses the first Task", async () => {
    installWide();
    mockWidth(900);
    const scrolling = stubScrollIntoView();
    const view = render(() => (
      <Harness
        tasks={[task("todo-1", "ready"), task("doing-1", "claimed", { claimed_by: "bot-a" })]}
        bots={[botOf("bot-a", "Assigned")]}
        groupReading
      />
    ));
    const bar = await waitFor(() => {
      const found = view.container.querySelector<HTMLElement>("[data-group-bar]");
      if (!found) throw new Error("no wide bar");
      return found;
    });
    const jump = within(bar).getByRole("button", { name: "Jump to group" });
    jump.focus();
    flush(() => fireEvent.click(jump));
    await waitFor(() =>
      expect(document.activeElement?.getAttribute("data-lane-jump")).toBe("todo"),
    );
    fireEvent.keyDown(document.activeElement!, { key: "ArrowDown" });
    expect(document.activeElement?.getAttribute("data-lane-jump")).toBe("doing");
    flush(() => fireEvent.click(document.activeElement!));
    await waitFor(() => expect(document.activeElement).toBe(cardOf(view.container, "doing-1")));
    expect(scrolling.targets[0]).toBe(view.container.querySelector('[data-lane="doing"]'));
  });

  it("jumps by keyboard from a long direct column to the first attention card", async () => {
    installWide();
    mockWidth(900);
    const scrolling = stubScrollIntoView();
    const directRows = Array.from({ length: 12 }, (_, index) =>
      task(`direct-${index + 1}`, "in_progress"),
    );
    const attentionRows = [task("attention-1", "blocked"), task("attention-2", "blocked")];
    const requestEntries = Object.fromEntries(
      directRows.map((row) => [
        row.task,
        [{ id: `q-${row.task}`, kind: "question" as const, summary: "Pick one" }],
      ]),
    );
    const view = render(() => (
      <Harness
        tasks={[...directRows, ...attentionRows]}
        requestEntries={requestEntries}
        groupReading
      />
    ));
    const bar = await waitFor(() => {
      const found = view.container.querySelector<HTMLElement>("[data-group-bar]");
      if (!found) throw new Error("no wide bar");
      return found;
    });
    const jump = within(bar).getByRole("button", { name: "Jump to group" });
    jump.focus();
    flush(() => fireEvent.click(jump));
    await waitFor(() =>
      expect(document.activeElement?.getAttribute("data-lane-jump")).toBe("direct"),
    );
    fireEvent.keyDown(document.activeElement!, { key: "ArrowDown" });
    expect(document.activeElement?.getAttribute("data-lane-jump")).toBe("attention");
    flush(() => fireEvent.click(document.activeElement!));
    await waitFor(() => expect(document.activeElement).toBe(cardOf(view.container, "attention-1")));
    expect(scrolling.targets[0]).toBe(view.container.querySelector("#board-lane-attention"));
  });

  it("keeps filter no-match clear on the Group Board instead of treating it as blank", async () => {
    installNarrow();
    mockWidth(700);
    const view = render(() => (
      <Harness
        tasks={[task("todo-1", "ready", { tags: ["design"] })]}
        initialFilter={{ tags: ["release"], assignee: null }}
        groupReading
        onLoadArchived={vi.fn()}
      />
    ));
    expect(view.getByText("No Tasks match these filters.")).toBeTruthy();
    expect(
      view.container.querySelector(".board-lanes")?.classList.contains("board-lanes--empty"),
    ).toBe(false);
    expect(view.queryByRole("button", { name: "New Task" })).toBeNull();
    const empty = view.container.querySelector<HTMLElement>(".board-lanes__empty");
    if (!empty) throw new Error("no filtered empty state");
    const clear = within(empty).getByRole("button", { name: "Clear filters" });
    flush(() => fireEvent.click(clear));
    await waitFor(() => expect(view.container.querySelectorAll("[data-task]")).toHaveLength(1));
    expect(view.container.querySelector("[data-current]")).toBeTruthy();
  });

  it("keeps archived titles, full dates, and independent open/restore controls per row", async () => {
    installNarrow();
    mockWidth(700);
    const archivedA = task("archived-a", "completed", {
      title: "Archive the old rollout plan",
      archived_at: "2026-12-30T12:34:00.000Z",
    });
    const archivedB = task("archived-b", "completed", {
      title: "Export feedback screenshots",
      archived_at: "2026-12-29T08:05:00.000Z",
    });
    const commands = { command: vi.fn(async () => ({})) } as unknown as Commands;
    const permissionsOf = (row: TaskView) =>
      ({ canUnarchive: row.task === "archived-a" }) as TaskPermissions;
    const onOpen = vi.fn();
    const view = render(() => (
      <Harness
        tasks={[]}
        archivedTasks={[archivedA, archivedB]}
        archivedTasksLoaded
        onLoadArchived={vi.fn()}
        commands={commands}
        permissionsOf={permissionsOf}
        account={ownerAccount}
        onOpen={onOpen}
        groupReading
      />
    ));
    flush(() => fireEvent.click(view.getByRole("button", { name: "View archived" })));
    await waitFor(() => expect(view.getByRole("heading", { name: "Archived" })).toBeTruthy());
    const rows = [...view.container.querySelectorAll<HTMLLIElement>(".board-lanes__archived-row")];
    expect(rows).toHaveLength(2);
    const opens = rows.map((row) =>
      row.querySelector<HTMLButtonElement>(".board-lanes__archived-open"),
    );
    expect(
      opens.map((open) => open?.querySelector(".board-lanes__archived-name")?.textContent),
    ).toEqual(["Archive the old rollout plan", "Export feedback screenshots"]);
    expect(opens.map((open) => open?.querySelector("time")?.getAttribute("datetime"))).toEqual([
      "2026-12-30T12:34:00.000Z",
      "2026-12-29T08:05:00.000Z",
    ]);
    for (const open of opens) {
      expect(open?.querySelector("time")?.textContent).toMatch(/2026/);
    }
    const restores = [
      ...view.container.querySelectorAll<HTMLButtonElement>(".board-lanes__archived-row > .btn"),
    ];
    expect(restores).toHaveLength(1);
    expect(restores[0]?.closest(".board-lanes__archived-row")).toBe(rows[0]);
    opens[0]?.focus();
    expect(document.activeElement).toBe(opens[0]);
    restores[0]?.focus();
    expect(document.activeElement).toBe(restores[0]);
    opens[1]?.focus();
    expect(document.activeElement).toBe(opens[1]);
    flush(() => fireEvent.click(opens[1]!));
    expect(onOpen).toHaveBeenCalledWith(archivedB);
  });

  it("keeps only-canceled counts complete for 1/12/123 tasks with and without create", async () => {
    installNarrow();
    mockWidth(700);
    for (const count of [1, 12, 123]) {
      const rows = Array.from({ length: count }, (_, index) =>
        task(`canceled-${index + 1}`, "canceled", {
          title: index === 0 ? "Old rollout draft" : `Old rollout draft ${index + 1}`,
        }),
      );
      const view = render(() => (
        <Harness
          tasks={rows}
          groupReading
          onLoadArchived={vi.fn()}
          barActions={
            <button type="button" data-test-bar-action>
              Create Task
            </button>
          }
        />
      ));
      const details = view.container.querySelector<HTMLDetailsElement>("details");
      await waitFor(() => expect(details?.open).toBe(true));
      const summary = details?.querySelector("summary");
      expect(summary?.textContent).toContain("Canceled");
      expect(summary?.textContent).toContain(String(count));
      expect(summary?.textContent?.replace(/\s+/g, " ").trim()).toBe(`Canceled ${count}`);
      expect(view.container.querySelector(".board-lanes__current-visual")).toBeNull();
      expect(view.getByRole("button", { name: "View archived" })).toBeTruthy();
      expect(view.container.querySelector("[data-test-bar-action]")).toBeTruthy();
      flush(() => fireEvent.click(summary!));
      await waitFor(() => expect(details?.open).toBe(false));
      expect(summary?.textContent).toContain(String(count));
      flush(() => fireEvent.click(summary!));
      await waitFor(() => expect(details?.open).toBe(true));
      cleanup();
    }
    const readonly = render(() => (
      <Harness
        tasks={Array.from({ length: 12 }, (_, index) =>
          task(`canceled-ro-${index + 1}`, "canceled"),
        )}
        groupReading
        onLoadArchived={vi.fn()}
      />
    ));
    const details = readonly.container.querySelector<HTMLDetailsElement>("details");
    await waitFor(() => expect(details?.open).toBe(true));
    expect(details?.querySelector("summary")?.textContent).toContain("12");
    expect(readonly.getByRole("button", { name: "View archived" })).toBeTruthy();
    expect(readonly.container.querySelector("[data-test-bar-action]")).toBeNull();
  });

  it("keeps the canceled fold and actions reachable without archive access on narrow and wide boards", async () => {
    for (const wide of [false, true]) {
      if (wide) {
        installWide();
        mockWidth(900);
      } else {
        installNarrow();
        mockWidth(700);
      }
      for (const collapsed of [false, true]) {
        const view = render(() => (
          <Harness tasks={[task("canceled-only", "canceled")]} groupReading />
        ));
        const details = view.container.querySelector<HTMLDetailsElement>("details");
        await waitFor(() => expect(details?.open).toBe(true));
        if (collapsed) {
          flush(() => fireEvent.click(details!.querySelector("summary")!));
          await waitFor(() => expect(details?.open).toBe(false));
        }
        expect(view.queryByRole("button", { name: "View archived" })).toBeNull();
        expect(view.queryByRole("button", { name: /Jump to group/ })).toBeNull();
        expect(document.querySelector('[role="menu"]')).toBeNull();
        expect(view.container.querySelector(".board-lanes__archive-link")).toBeNull();
        cleanup();
      }
      vi.restoreAllMocks();
    }
  });

  it("keeps the non-Group lane icons on the shared play/clock/alert/check set", async () => {
    installWide();
    mockWidth(900);
    const view = render(() => (
      <Harness
        tasks={[
          task("todo-1", "ready"),
          task("doing-1", "claimed"),
          task("attention-1", "blocked"),
          task("done-1", "completed"),
        ]}
      />
    ));
    await waitFor(() => expect(view.container.querySelectorAll("[data-lane]")).toHaveLength(4));
    const hrefs = [...view.container.querySelectorAll("[data-lane] h2 use")].map((use) =>
      use.getAttribute("href"),
    );
    expect(hrefs).toContain("/sprite.svg#i-clock");
    expect(hrefs).toContain("/sprite.svg#i-play");
    expect(hrefs).toContain("/sprite.svg#i-alert");
    expect(hrefs).toContain("/sprite.svg#i-check");
    expect(hrefs).not.toContain("/sprite.svg#i-inbox");
  });

  it("keeps focus outside the board when a container reset closes Archived", async () => {
    installWide();
    mockWidth(900);
    const onLoadArchived = vi.fn();
    const [containerKey, setContainerKey] = createSignal("g1");
    const view = render(() => (
      <Harness
        containerKey={containerKey()}
        tasks={[task("todo-1", "ready")]}
        groupReading
        onLoadArchived={onLoadArchived}
      />
    ));
    const bar = await waitFor(() => {
      const found = view.container.querySelector<HTMLElement>("[data-group-bar]");
      if (!found) throw new Error("no wide bar");
      return found;
    });
    const jump = within(bar).getByRole("button", { name: "Jump to group" });
    flush(() => fireEvent.click(jump));
    const menu = await waitFor(() => {
      const found = document.querySelector<HTMLElement>('[role="menu"]');
      if (!found) throw new Error("no jump menu");
      return found;
    });
    flush(() => fireEvent.click(within(menu).getByRole("menuitem", { name: "View archived" })));
    await waitFor(() =>
      expect(document.activeElement).toBe(view.getByRole("button", { name: "Back to Tasks" })),
    );
    const outside = document.createElement("button");
    outside.type = "button";
    outside.textContent = "Outside";
    document.body.append(outside);
    try {
      outside.focus();
      flush(() => setContainerKey("g2"));
      await waitFor(() => expect(view.queryByRole("heading", { name: "Archived" })).toBeNull());
      await new Promise((resolve) => setTimeout(resolve, 0));
      expect(document.activeElement).toBe(outside);
    } finally {
      outside.remove();
    }
  });

  it("keeps focus outside the board when the reader moved it before returning", async () => {
    installNarrow();
    mockWidth(700);
    const view = render(() => (
      <Harness tasks={[task("canceled-1", "canceled")]} groupReading onLoadArchived={vi.fn()} />
    ));
    const entry = await waitFor(() => view.getByRole("button", { name: "View archived" }));
    flush(() => fireEvent.click(entry));
    const back = await waitFor(() => view.getByRole("button", { name: "Back to Tasks" }));
    const outside = document.createElement("button");
    outside.type = "button";
    outside.textContent = "Outside";
    document.body.append(outside);
    try {
      outside.focus();
      flush(() => fireEvent.click(back));
      await waitFor(() => expect(view.queryByRole("heading", { name: "Archived" })).toBeNull());
      await new Promise((resolve) => setTimeout(resolve, 0));
      expect(document.activeElement).toBe(outside);
    } finally {
      outside.remove();
    }
  });

  it("keeps standalone Board archive focus at baseline without moving it", async () => {
    installWide();
    mockWidth(900);
    const view = render(() => (
      <Harness tasks={[task("todo-1", "ready")]} onLoadArchived={vi.fn()} />
    ));
    const entry = await waitFor(() => view.getByRole("button", { name: "View archived" }));
    entry.focus();
    flush(() => fireEvent.click(entry));
    await waitFor(() => expect(view.getByRole("heading", { name: "Archived" })).toBeTruthy());
    const back = view.getByRole("button", { name: "Back to Tasks" });
    expect(document.activeElement).not.toBe(back);
    const outside = document.createElement("button");
    outside.type = "button";
    outside.textContent = "Outside";
    document.body.append(outside);
    try {
      outside.focus();
      flush(() => fireEvent.click(back));
      await waitFor(() => expect(view.queryByRole("heading", { name: "Archived" })).toBeNull());
      await new Promise((resolve) => setTimeout(resolve, 0));
      expect(document.activeElement).toBe(outside);
    } finally {
      outside.remove();
    }
  });

  it("falls back to the view switch when the archive entry disappears on return", async () => {
    installWide();
    mockWidth(900);
    const onLoadArchived = vi.fn();
    const [hasArchive, setHasArchive] = createSignal(true);
    const unrelated = document.createElement("div");
    unrelated.className = "chat__group-views";
    const unrelatedTab = document.createElement("button");
    unrelatedTab.type = "button";
    unrelatedTab.className = "segmented__item";
    unrelatedTab.tabIndex = 0;
    unrelatedTab.textContent = "Unrelated";
    unrelated.append(unrelatedTab);
    document.body.append(unrelated);
    const fallbackTab = document.createElement("button");
    fallbackTab.type = "button";
    fallbackTab.tabIndex = 0;
    fallbackTab.textContent = "Fallback";
    document.body.append(fallbackTab);
    try {
      const view = render(() => (
        <Harness
          tasks={[task("todo-1", "ready")]}
          groupReading
          onLoadArchived={hasArchive() ? onLoadArchived : undefined}
          archiveReturnFallback={() => fallbackTab}
        />
      ));
      const bar = await waitFor(() => {
        const found = view.container.querySelector<HTMLElement>("[data-group-bar]");
        if (!found) throw new Error("no wide bar");
        return found;
      });
      const jump = within(bar).getByRole("button", { name: "Jump to group" });
      flush(() => fireEvent.click(jump));
      const menu = await waitFor(() => {
        const found = document.querySelector<HTMLElement>('[role="menu"]');
        if (!found) throw new Error("no jump menu");
        return found;
      });
      flush(() => fireEvent.click(within(menu).getByRole("menuitem", { name: "View archived" })));
      await waitFor(() => expect(onLoadArchived).toHaveBeenCalledTimes(1));
      const back = view.getByRole("button", { name: "Back to Tasks" });
      await waitFor(() => expect(document.activeElement).toBe(back));
      flush(() => setHasArchive(false));
      flush(() => fireEvent.click(back));
      await waitFor(() => expect(view.queryByRole("heading", { name: "Archived" })).toBeNull());
      await waitFor(() => expect(document.activeElement).toBe(fallbackTab));
      expect(document.activeElement).not.toBe(unrelatedTab);
    } finally {
      unrelated.remove();
      fallbackTab.remove();
    }
  });
});
