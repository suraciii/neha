// Shared harness, fixtures, and browser stubs for the BoardLanes test files.

import { cleanup } from "@solidjs/testing-library";
import type { JSX } from "@solidjs/web";
import { createSignal, flush } from "solid-js";
import { afterEach, vi } from "vitest";
import type { Account, Bot, Commands, TaskState, TaskView, WorkPlanSummary } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import {
  noTaskFilter,
  setSpaceExternalOrigin,
  type TaskFilter,
  type TaskLiveInfo,
  type TaskPermissions,
  type TaskRequestItem,
} from "@/shared/lib/domain";
import { stubMatchMedia } from "@/test/browserEnv";
import { botOf as buildBot } from "@/test/builders";
import BoardTaskLanes, {
  type BoardTaskAttachment,
  BoardTaskFilter,
  type BoardTaskSource,
  focusTaskFilterAfterClear,
} from "./BoardLanes";

export function botOf(id: string, name: string): Bot {
  return buildBot({ id, name, computer: "c1", chat: `chat-${id}` });
}

export function task(id: string, state: TaskState, overrides: Partial<TaskView> = {}): TaskView {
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

export function titlesFor(rows: TaskView[]): Record<string, string> {
  return Object.fromEntries(rows.map((row) => [row.thread, `Title ${row.task}`]));
}

export interface HarnessProps {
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
  workPlanOf?: (task: TaskView) => WorkPlanSummary | null;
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

export function Harness(props: HarnessProps) {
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
          workPlanOf={props.workPlanOf}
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

export function cardsIn(container: ParentNode, lane: string): string[] {
  return [
    ...container.querySelectorAll<HTMLButtonElement>(`[data-lane="${lane}"] [data-task]`),
  ].map((card) => card.dataset.task ?? "");
}

export function installNarrow(reduced = false) {
  return stubMatchMedia({
    matches: (query) =>
      query.includes("prefers-reduced-motion") ? reduced : query.includes("max-width: 900px"),
  });
}

export function installWide() {
  return stubMatchMedia({
    matches: (query) => (query.includes("prefers-reduced-motion") ? false : false),
  });
}

export function mockWidth(width: number): void {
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

export function ago(milliseconds: number): string {
  return new Date(Date.now() - milliseconds).toISOString();
}

export function useBoardLanesHooks() {
  afterEach(() => {
    cleanup();
    vi.unstubAllGlobals();
    vi.restoreAllMocks();
    Reflect.deleteProperty(navigator, "clipboard");
    flush(() => setSpaceExternalOrigin(null));
    flush(() => setLocale("en-US"));
  });
}
