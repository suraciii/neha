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
  type TaskFilter,
  type TaskLiveInfo,
  type TaskRequestItem,
  taskPermissions,
} from "@/shared/lib/domain";
import { stubMatchMedia, stubScrollIntoView } from "@/test/browserEnv";
import { botOf as buildBot } from "@/test/builders";
import BoardTaskLanes, {
  type BoardTaskAttachment,
  BoardTaskFilter,
  type BoardTaskLiveInfo,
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
  tasks: TaskView[] | (() => TaskView[]);
  titles?: Record<string, string>;
  bots?: Bot[];
  requestEntries?: Record<string, TaskRequestItem[]>;
  dependentsByTask?: Record<string, number>;
  sourceOf?: (row: TaskView) => BoardTaskSource | null;
  attachmentOf?: (row: TaskView) => BoardTaskAttachment | null;
  filtersOpen?: boolean;
  emptyTitle?: string;
  emptyDescription?: string;
  initialFilter?: TaskFilter;
  onOpen?: (row: TaskView) => void;
  restoreFocus?: string | null;
  onFocusRestored?: () => void;
  groupReading?: boolean;
  barActions?: JSX.Element;
  filterInfo?: JSX.Element;
  liveOf?: (task: TaskView) => BoardTaskLiveInfo | null;
  notRunningCount?: number;
  isTaskNotRunning?: (task: TaskView) => boolean;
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
          tasks={rows()}
          titles={props.titles ?? titlesFor(rows())}
          bots={props.bots ?? []}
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
          restoreFocus={props.restoreFocus ?? null}
          onFocusRestored={props.onFocusRestored}
          groupReading={props.groupReading}
          barActions={props.barActions}
          filterInfo={props.filterInfo}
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
    expect(view.container.querySelector('[data-task="failed-1"]')?.textContent).toContain(
      "Run failed",
    );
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
    const details = view.container.querySelector<HTMLDetailsElement>(".board-lanes__canceled");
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
    const details = () =>
      view.container.querySelector<HTMLDetailsElement>(".board-lanes__canceled");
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
    expect(view.container.querySelector(".board-lanes__jump-control")).toBeNull();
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
    expect(view.container.querySelector(".board-lanes__jump-control")).toBeNull();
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
    const details = view.container.querySelector<HTMLDetailsElement>(".board-lanes__canceled");
    await waitFor(() => expect(details?.open).toBe(true));
    expect(view.container.querySelectorAll(".board-lanes__lane")).toHaveLength(0);
    expect(view.container.querySelector(".board-lanes__current")).toBeNull();
    expect(view.container.querySelector(".board-lanes__jump-control")).toBeNull();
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
    const details = view.container.querySelector<HTMLDetailsElement>(".board-lanes__canceled");
    await waitFor(() => expect(details).toBeTruthy());
    expect(view.container.querySelector(".board-lanes__jump-control")).toBeNull();

    const summary = details?.querySelector<HTMLElement>("summary");
    if (!summary) throw new Error("no canceled summary");
    flush(() => fireEvent.click(summary));
    await waitFor(() =>
      expect(view.container.querySelector(".board-lanes__jump-control")).toBeTruthy(),
    );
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
    await waitFor(() =>
      expect(view.container.querySelector(".board-lanes__jump-control")).toBeNull(),
    );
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
    const summary = view.container.querySelector<HTMLElement>(".board-lanes__canceled summary");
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
    expect(view.container.querySelector(".board-lanes__jump-control")).toBeNull();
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
    expect(actionIds()).toEqual(["complete", "stop", "open", "edit", "cancel"]);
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
    expect(actionIds()).toEqual(["reopen", "open", "edit", "archive"]);
    expect(document.querySelectorAll('[role="menu"] [role="separator"]')).toHaveLength(1);
    // Pressing the trigger again closes its menu.
    flush(() => fireEvent.click(reopenTrigger));
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeNull());

    flush(() => fireEvent.click(view.container.querySelector('[data-task-menu="retry-me"]')!));
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeTruthy());
    expect(actionIds()).toEqual(["complete", "retry", "open", "edit", "cancel"]);
    expect(document.querySelectorAll('[role="menu"] [role="separator"]')).toHaveLength(2);
    expect(document.querySelector('[data-task-menu-action="retry"]')?.textContent).toBe("Retry");
    expect(document.querySelector('[data-task-menu-action="reopen"]')).toBeNull();
  });

  it("leaves a read-only card's native context menu alone", async () => {
    const rows = [task("read-only", "ready")];
    const { commands } = commandSpy();
    const { view } = renderLanes({ rows, commands, account: readerAccount });
    await waitFor(() =>
      expect(view.container.querySelector('[data-task="read-only"]')).toBeTruthy(),
    );
    // The card only offers Open, so no `...` trigger and no hijacked menu.
    expect(view.container.querySelector("[data-task-menu]")).toBeNull();
    const card = view.container.querySelector<HTMLButtonElement>('[data-task="read-only"]')!;
    const event = new MouseEvent("contextmenu", {
      bubbles: true,
      cancelable: true,
      button: 2,
    });
    flush(() => card.dispatchEvent(event));
    expect(event.defaultPrevented).toBe(false);
    expect(document.querySelector('[role="menu"]')).toBeNull();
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
    expect(actionIds()).toEqual(["complete", "open", "source", "edit", "cancel"]);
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
    const liveMap: Record<string, BoardTaskLiveInfo | null> = {
      doing: { activity: "running" },
    };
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

    // No permanent per-row menu on the phone list; the card itself opens the
    // Thread detail where the task actions live.
    expect(view.container.querySelector("[data-task-menu]")).toBeNull();
    const directCard = view.container.querySelector<HTMLButtonElement>('[data-task="direct"]');
    expect(directCard?.classList.contains("board-lanes__card--decision")).toBe(true);
    expect(directCard?.classList.contains("board-lanes__card--index")).toBe(true);
    expect(directCard?.textContent).toContain("Waiting for your approval");
    expect(directCard?.textContent).toContain("Use the browser");
    expect(directCard?.textContent).toContain("Confirm demo time");
    expect(directCard?.querySelector("[data-cue] use")).toBeTruthy();
    expect(directCard?.querySelector("[data-task-person]")).toBeNull();
    expect(directCard?.querySelector("[data-task-labels]")).toBeNull();
    expect(directCard?.getAttribute("aria-label")).toContain("Waiting on you");
    expect(directCard?.getAttribute("aria-label")).toContain("Use the browser");
    flush(() => fireEvent.click(directCard!));
    expect(onOpen).toHaveBeenCalledWith(expect.objectContaining({ task: "direct" }));

    const attentionCard =
      view.container.querySelector<HTMLButtonElement>('[data-task="attention"]');
    expect(attentionCard?.textContent).toContain("Blocked");
    expect(attentionCard?.textContent).toContain("Waiting on owner D1–D2");
    expect(attentionCard?.textContent).toContain("Export screenshots");
    expect(attentionCard?.textContent).toContain("Affects 2 Tasks");
    expect(attentionCard?.querySelector('[data-cue="blocked"]')).toBeTruthy();
    expect(attentionCard?.querySelector("[data-task-person]")).toBeNull();

    const doingCard = view.container.querySelector<HTMLButtonElement>('[data-task="doing"]');
    expect(doingCard?.classList.contains("board-lanes__card--decision")).toBe(true);
    expect(doingCard?.textContent).toContain("Check usage card");
    expect(doingCard?.textContent).toContain("Working");
    expect(doingCard?.querySelector("[data-task-person]")?.textContent).toContain("Assigned");
    expect(doingCard?.querySelector("[data-task-age]")).toBeNull();
    expect(doingCard?.querySelector("[data-task-labels]")).toBeNull();

    const todoCard = view.container.querySelector<HTMLButtonElement>('[data-task="todo"]');
    expect(todoCard?.classList.contains("board-lanes__card--compact")).toBe(true);
    expect(todoCard?.classList.contains("board-lanes__card--decision")).toBe(false);
    expect(todoCard?.textContent).toContain("Prepare demo");
    expect(todoCard?.querySelector("[data-task-person]")?.textContent).toContain("Assigned");
    expect(todoCard?.querySelector("[data-task-age]")?.textContent).toBe("Created 1 hr ago");

    const doneCard = view.container.querySelector<HTMLButtonElement>('[data-task="done"]');
    expect(doneCard?.classList.contains("board-lanes__card--compact")).toBe(true);
    expect(doneCard?.textContent).toBe("Fix preview orientation");
    expect(doneCard?.querySelector("[data-task-meta]")).toBeNull();
    expect(doneCard?.querySelector("[data-task-person]")).toBeNull();
    expect(doneCard?.querySelector("[data-task-age]")).toBeNull();
    expect(doneCard?.querySelector("[data-task-labels]")).toBeNull();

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
      task("approval", "blocked", { title: "Send beta invitations" }),
      task("credential", "blocked", { title: "Connect mail" }),
      task("control", "blocked", { title: "Share screen" }),
      task("multi", "blocked", { title: "Prepare beta invitations" }),
      task("mixed", "blocked", { title: "Mixed requests" }),
    ];
    const requestEntries: Record<string, TaskRequestItem[]> = {
      question: [{ id: "q1", kind: "question", summary: "Does Thursday at 10 am work?" }],
      same: [{ id: "q2", kind: "question", summary: "Send invitations" }],
      approval: [{ id: "a1", kind: "approval", summary: "Allow the invitation email?" }],
      credential: [{ id: "c1", kind: "credential", summary: "Vault entry" }],
      control: [{ id: "t1", kind: "control_request", summary: "Take control of the screen" }],
      multi: [
        { id: "q3", kind: "question", summary: "Which list?" },
        { id: "a2", kind: "approval", summary: "Allow sending email?" },
      ],
      mixed: [
        { id: "q4", kind: "question", summary: "Which?" },
        { id: "c2", kind: "credential", summary: "Sign in" },
      ],
    };
    const view = render(() => (
      <Harness tasks={rows} requestEntries={requestEntries} groupReading />
    ));
    await waitFor(() =>
      expect(view.container.querySelectorAll("button[data-task]")).toHaveLength(rows.length),
    );

    const question = view.container.querySelector<HTMLButtonElement>('[data-task="question"]');
    expect(question?.querySelector("[data-cue]")?.textContent).toBe("Waiting on you");
    expect(question?.querySelector("[data-cue] use")?.getAttribute("href")).toContain("i-message");
    expect(question?.querySelector("[data-card-preview]")?.textContent).toBe(
      "Does Thursday at 10 am work?",
    );
    expect(question?.querySelector("[data-card-context]")?.textContent).toBe("Confirm demo time");
    expect(question?.querySelector("[data-task-person]")).toBeNull();

    const same = view.container.querySelector<HTMLButtonElement>('[data-task="same"]');
    expect(same?.querySelector("[data-card-preview]")).toBeNull();
    expect(same?.querySelector("[data-card-title]")?.textContent).toBe("Send invitations");
    expect(same?.textContent?.split("Send invitations")).toHaveLength(2);

    const approval = view.container.querySelector<HTMLButtonElement>('[data-task="approval"]');
    expect(approval?.querySelector("[data-cue]")?.textContent).toBe("Waiting for your approval");
    expect(approval?.querySelector("[data-cue] use")?.getAttribute("href")).toContain("i-shield");
    expect(approval?.querySelector("[data-card-preview]")?.textContent).toBe(
      "Allow the invitation email?",
    );

    const credential = view.container.querySelector<HTMLButtonElement>('[data-task="credential"]');
    expect(credential?.querySelector("[data-cue]")?.textContent).toBe("Credential needed");
    expect(credential?.querySelector("[data-card-preview]")?.textContent).toBe("Vault entry");

    const control = view.container.querySelector<HTMLButtonElement>('[data-task="control"]');
    expect(control?.querySelector("[data-cue]")?.textContent).toBe("Take control requested");

    const multi = view.container.querySelector<HTMLButtonElement>('[data-task="multi"]');
    expect(multi?.querySelector("[data-cue]")?.textContent).toBe("1 to answer · 1 to approve");
    expect(multi?.querySelector("[data-cue] use")).toBeNull();
    expect(multi?.querySelector("[data-card-preview]")).toBeNull();
    expect(multi?.querySelector("[data-card-title]")?.textContent).toBe("Prepare beta invitations");
    expect(multi?.textContent).not.toContain("Which list?");

    const mixed = view.container.querySelector<HTMLButtonElement>('[data-task="mixed"]');
    expect(mixed?.querySelector("[data-cue]")?.textContent).toBe("2 waiting for you");
    expect(mixed?.querySelector("[data-card-preview]")).toBeNull();
    expect(mixed?.querySelector("[data-card-title]")?.textContent).toBe("Mixed requests");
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
    ];
    const view = render(() => (
      <Harness
        tasks={rows}
        dependentsByTask={{ failed: 1, blocked: 3, noreason: 2, same: 4 }}
        groupReading
      />
    ));
    await waitFor(() =>
      expect(view.container.querySelectorAll("button[data-task]")).toHaveLength(rows.length),
    );

    const failed = view.container.querySelector<HTMLButtonElement>('[data-task="failed"]');
    expect(failed?.querySelector("[data-cue]")?.textContent).toBe("Failed");
    expect(failed?.querySelector('[data-cue="failed"]')).toBeTruthy();
    expect(failed?.querySelector("[data-card-preview]")?.textContent).toBe(
      "Original expired. Upload it again.",
    );
    expect(failed?.querySelector("[data-card-context]")?.textContent).toBe("Export screenshots");
    expect(failed?.querySelector("[data-task-impact]")?.textContent).toBe("Affects 1 Task");

    const blocked = view.container.querySelector<HTMLButtonElement>('[data-task="blocked"]');
    expect(blocked?.querySelector("[data-cue]")?.textContent).toBe("Blocked");
    expect(blocked?.querySelector("[data-card-preview]")?.textContent).toBe("Missing test report.");
    expect(blocked?.querySelector("[data-task-impact]")?.textContent).toBe("Affects 3 Tasks");

    const noreason = view.container.querySelector<HTMLButtonElement>('[data-task="noreason"]');
    expect(noreason?.querySelector("[data-cue]")?.textContent).toBe("Failed");
    expect(noreason?.querySelector("[data-card-preview]")).toBeNull();
    expect(noreason?.querySelector("[data-card-title]")?.textContent).toBe("Combine demo files");
    expect(noreason?.querySelector("[data-task-impact]")?.textContent).toBe("Affects 2 Tasks");

    const same = view.container.querySelector<HTMLButtonElement>('[data-task="same"]');
    expect(same?.querySelector("[data-card-preview]")).toBeNull();
    expect(same?.querySelector("[data-card-title]")?.textContent).toBe("Send report");
    expect(same?.textContent?.split("Send report")).toHaveLength(2);
  });

  it("keeps doing status on the left and leaves the time slot empty", async () => {
    installNarrow();
    mockWidth(700);
    const rows = [
      task("working", "claimed", { title: "Check usage card" }),
      task("queued", "in_progress", { title: "Prepare demo" }),
      task("not-running", "in_progress", { title: "Keep reading place" }),
      task("failed", "claimed", { title: "Fix keyboard overlap" }),
      task("missing", "claimed", { title: "Check empty board" }),
    ];
    const liveMap: Record<string, BoardTaskLiveInfo | null> = {
      working: { activity: "running" },
      queued: { activity: "running", queued: true },
      "not-running": { activity: "idle", lastActivity: "2026-01-01T00:00:00.000Z" },
      failed: { activity: "failed" },
      missing: null,
    };
    const view = render(() => (
      <Harness tasks={rows} liveOf={(row) => liveMap[row.task] ?? null} groupReading />
    ));
    await waitFor(() =>
      expect(view.container.querySelectorAll("button[data-task]")).toHaveLength(rows.length),
    );

    const working = view.container.querySelector<HTMLButtonElement>('[data-task="working"]');
    expect(working?.querySelector("[data-cue]")?.textContent).toBe("Working");
    expect(working?.querySelector('[data-cue="working"]')).toBeTruthy();
    expect(working?.querySelector("[data-task-age]")).toBeNull();

    const queued = view.container.querySelector<HTMLButtonElement>('[data-task="queued"]');
    expect(queued?.querySelector("[data-cue]")?.textContent).toBe("Queued");
    expect(queued?.querySelector('[data-cue="queued"]')).toBeTruthy();

    const notRunning = view.container.querySelector<HTMLButtonElement>('[data-task="not-running"]');
    expect(notRunning?.querySelector("[data-cue]")?.textContent).toBe("Not running");
    expect(notRunning?.querySelector('[data-cue="not-running"]')).toBeTruthy();

    const failed = view.container.querySelector<HTMLButtonElement>('[data-task="failed"]');
    expect(failed?.querySelector("[data-cue]")?.textContent).toBe("Run failed");
    expect(failed?.querySelector('[data-cue="failed"]')).toBeTruthy();

    const missing = view.container.querySelector<HTMLButtonElement>('[data-task="missing"]');
    expect(missing?.textContent).toBe("Check empty board");
    expect(missing?.querySelector("[data-task-meta]")).toBeNull();
    expect(missing?.getAttribute("aria-label")).toContain("Status unavailable");

    for (const card of view.container.querySelectorAll<HTMLButtonElement>("button[data-task]")) {
      expect(card.querySelector("[data-task-age]")).toBeNull();
      expect(card.textContent).not.toMatch(/\b\d+\s*(?:m|min|hr|h)\b/);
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
    ];
    const view = render(() => (
      <Harness tasks={rows} bots={[botOf("bot-a", "Assigned")]} groupReading />
    ));
    await waitFor(() =>
      expect(view.container.querySelectorAll("button[data-task]")).toHaveLength(rows.length),
    );

    const assigned = view.container.querySelector<HTMLButtonElement>('[data-task="assigned"]');
    expect(assigned?.classList.contains("board-lanes__card--compact")).toBe(true);
    expect(assigned?.querySelector("[data-task-person]")?.textContent).toContain("Assigned");
    expect(assigned?.querySelector("[data-task-age]")?.textContent).toBe("Created 1 hr ago");

    const unassigned = view.container.querySelector<HTMLButtonElement>('[data-task="unassigned"]');
    expect(unassigned?.querySelector("[data-task-person]")?.textContent).toContain("Unassigned");
    expect(unassigned?.querySelector("[data-task-age]")?.textContent).toBe("Created 2 hr ago");

    const depOne = view.container.querySelector<HTMLButtonElement>('[data-task="dep-one"]');
    expect(depOne?.querySelector("[data-task-prerequisite]")?.textContent).toBe(
      "Waiting for Prepare demo",
    );
    expect(depOne?.querySelector("[data-task-person]")).toBeNull();
    expect(depOne?.querySelector("[data-task-age]")).toBeNull();

    const depMany = view.container.querySelector<HTMLButtonElement>('[data-task="dep-many"]');
    expect(depMany?.querySelector("[data-task-prerequisite]")?.textContent).toBe(
      "Waiting on 2 prerequisites",
    );
    expect(depMany?.querySelector("[data-task-age]")).toBeNull();

    const depUnknown = view.container.querySelector<HTMLButtonElement>('[data-task="dep-unknown"]');
    expect(depUnknown?.querySelector("[data-task-prerequisite]")?.textContent).toBe(
      "Waiting for a prerequisite",
    );
    expect(depUnknown?.querySelector("[data-task-age]")).toBeNull();

    const future = view.container.querySelector<HTMLButtonElement>('[data-task="future"]');
    expect(future?.querySelector("[data-task-person]")?.textContent).toContain("Unassigned");
    expect(future?.querySelector("[data-task-age]")).toBeNull();
    expect(future?.textContent).not.toContain("Created");
  });

  it("shares one attribution row for a lane whose tasks name the same Bot", async () => {
    installNarrow();
    mockWidth(700);
    const rows = [
      task("do1", "claimed", { title: "One", claimed_by: "bot-a" }),
      task("do2", "claimed", { title: "Two", claimed_by: "bot-a" }),
      task("todo1", "ready", {
        title: "Three",
        assignee: "bot-b",
        created: ago(60 * 60_000),
      }),
      task("todo2", "ready", {
        title: "Four",
        assignee: "bot-b",
        created: ago(60 * 60_000),
      }),
    ];
    const view = render(() => (
      <Harness
        tasks={rows}
        bots={[botOf("bot-a", "Assigned"), botOf("bot-b", "Worker")]}
        liveOf={() => ({ activity: "running" })}
        groupReading
      />
    ));
    await waitFor(() =>
      expect(view.container.querySelectorAll("button[data-task]")).toHaveLength(rows.length),
    );

    const doingSection = view.container.querySelector<HTMLElement>('[data-lane="doing"]');
    const doingShared = doingSection?.querySelector("[data-shared-owner]");
    expect(doingShared?.textContent).toContain("Assigned to Assigned");
    expect(doingShared?.querySelector(".bav")).toBeTruthy();
    expect(doingSection?.querySelectorAll("[data-shared-owner]")).toHaveLength(1);
    expect(doingSection?.querySelector("[data-task-person]")).toBeNull();

    const todoSection = view.container.querySelector<HTMLElement>('[data-lane="todo"]');
    const todoShared = todoSection?.querySelector("[data-shared-owner]");
    expect(todoShared?.textContent).toContain("Assigned to Worker");
    expect(todoSection?.querySelector("[data-task-person]")).toBeNull();
    expect(todoSection?.querySelectorAll("[data-task-age]")).toHaveLength(2);

    cleanup();
    const mixed = render(() => (
      <Harness
        tasks={[
          task("m1", "claimed", { title: "M1", claimed_by: "bot-a" }),
          task("m2", "claimed", { title: "M2", claimed_by: "bot-b" }),
          task("single", "ready", { title: "Single", assignee: "bot-a" }),
        ]}
        bots={[botOf("bot-a", "Assigned"), botOf("bot-b", "Worker")]}
        liveOf={() => ({ activity: "running" })}
        groupReading
      />
    ));
    await waitFor(() =>
      expect(mixed.container.querySelectorAll("button[data-task]")).toHaveLength(3),
    );
    expect(mixed.container.querySelector("[data-shared-owner]")).toBeNull();
    expect(
      mixed.container.querySelector('[data-task="m1"] [data-task-person]')?.textContent,
    ).toContain("Assigned");
    expect(
      mixed.container.querySelector('[data-task="m2"] [data-task-person]')?.textContent,
    ).toContain("Worker");
    expect(
      mixed.container.querySelector('[data-task="single"] [data-task-person]')?.textContent,
    ).toContain("Assigned");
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
      const card = view.container.querySelector<HTMLButtonElement>(`[data-task="${id}"]`);
      expect(card?.classList.contains("board-lanes__card--compact")).toBe(true);
      expect(card?.querySelector("[data-task-meta]")).toBeNull();
      expect(card?.querySelector("[data-task-person]")).toBeNull();
      expect(card?.querySelector("[data-task-age]")).toBeNull();
      expect(card?.querySelector("[data-task-labels]")).toBeNull();
    }
    expect(view.container.querySelector('[data-task="done1"]')?.textContent).toBe(
      "Fix preview orientation",
    );
    expect(view.container.querySelector('[data-task="gone"]')?.textContent).toBe("Old plan");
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
    ];
    const liveOf = () => ({ activity: "running" as const });

    const none = render(() => <Harness tasks={rows} liveOf={liveOf} groupReading />);
    await waitFor(() =>
      expect(none.container.querySelectorAll("button[data-task]")).toHaveLength(3),
    );
    expect(none.container.querySelectorAll("[data-task-labels]")).toHaveLength(0);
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
      expect(single.container.querySelectorAll("button[data-task]")).toHaveLength(3),
    );
    expect(single.container.querySelectorAll("[data-task-labels]")).toHaveLength(0);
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
      expect(multi.container.querySelectorAll("button[data-task]")).toHaveLength(3),
    );
    const three = multi.container.querySelector('[data-task="three"] [data-task-labels]');
    expect([...three!.querySelectorAll("[data-task-tag]")].map((tag) => tag.textContent)).toEqual([
      "chat",
      "design",
    ]);
    expect(three?.querySelector("[data-task-more-tags]")?.textContent).toBe("+1");
    expect(three?.querySelectorAll("button")).toHaveLength(0);
    expect(
      multi.container.querySelector('[data-task="three"]')?.getAttribute("aria-label"),
    ).toContain("chat · design · ui");

    const two = multi.container.querySelector('[data-task="two"] [data-task-labels]');
    expect([...two!.querySelectorAll("[data-task-tag]")].map((tag) => tag.textContent)).toEqual([
      "chat",
      "design",
    ]);
    expect(two?.querySelector("[data-task-more-tags]")).toBeNull();

    const one = multi.container.querySelector('[data-task="one"] [data-task-labels]');
    expect([...one!.querySelectorAll("[data-task-tag]")].map((tag) => tag.textContent)).toEqual([
      "chat",
    ]);
  });

  it("keeps four wide columns with decision work cards, compact history, and direct requests at the top of Needs attention", async () => {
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

    const directCard = view.container.querySelector<HTMLButtonElement>('[data-task="direct"]');
    expect(directCard?.classList.contains("board-lanes__card--decision")).toBe(true);
    expect(directCard?.classList.contains("board-lanes__card--index")).toBe(false);
    expect(directCard?.textContent).toContain("Waiting for your approval");
    expect(directCard?.textContent).toContain("Use the browser");
    expect(directCard?.textContent).toContain("Confirm demo time");

    const workCard = view.container.querySelector<HTMLButtonElement>('[data-task="doing"]');
    expect(workCard?.classList.contains("board-lanes__card--decision")).toBe(true);
    expect(workCard?.classList.contains("board-lanes__card--index")).toBe(false);
    expect(workCard?.querySelector("[data-task-meta]")).toBeTruthy();
    expect(workCard?.textContent).toContain("Assigned");
    expect(workCard?.textContent).toContain("Working");
    expect(workCard?.querySelector("[data-task-labels]")).toBeNull();

    const todoCard = view.container.querySelector<HTMLButtonElement>('[data-task="todo"]');
    expect(todoCard?.classList.contains("board-lanes__card--compact")).toBe(true);
    expect(todoCard?.querySelector("[data-task-labels]")).toBeNull();

    const doneCard = view.container.querySelector<HTMLButtonElement>('[data-task="done"]');
    expect(doneCard?.classList.contains("board-lanes__card--compact")).toBe(true);
    expect(doneCard?.querySelector("[data-task-meta]")).toBeNull();
    expect(doneCard?.textContent).toBe("Fix preview orientation");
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

  it("keeps current-group bar actions reachable on an empty Group Board", async () => {
    installNarrow();
    mockWidth(700);
    const view = render(() => (
      <Harness
        tasks={[]}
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
    expect(current?.textContent).toContain("Tasks");
    expect(view.container.textContent).toContain("No Tasks yet.");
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

  it("keeps wide bar actions on an empty Board and never collapses a Group Board to sparse", async () => {
    installWide();
    mockWidth(900);
    const empty = render(() => (
      <Harness
        tasks={[]}
        groupReading
        barActions={
          <button type="button" data-test-bar-action>
            Filter
          </button>
        }
      />
    ));
    await waitFor(() => expect(empty.container.querySelector("[data-group-bar]")).toBeTruthy());
    expect(empty.container.querySelector("[data-group-bar] [data-test-bar-action]")).toBeTruthy();
    empty.unmount();

    const single = render(() => <Harness tasks={[task("only", "ready")]} groupReading />);
    await waitFor(() => expect(single.container.querySelector("[data-group-bar]")).toBeTruthy());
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
});
