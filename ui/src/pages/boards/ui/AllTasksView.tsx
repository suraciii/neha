import { createEffect, createMemo, createSignal, onCleanup, Show } from "solid-js";
import type { TaskView } from "@/shared/api";
import { t } from "@/shared/i18n";
import {
  noTaskFilter,
  type TaskFilter,
  taskFilterActive,
  taskMatchesFilter,
  taskRequestEntries,
} from "@/shared/lib/domain";
import { messageFor } from "@/shared/lib/errors";
import Badge from "@/shared/ui/Badge";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import Icon from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import PageHeader from "@/shared/ui/PageHeader";
import { LoadingState } from "@/shared/ui/Spinner";
import TaskFormSheet from "@/shared/ui/TaskFormSheet";
import { BoardTaskFilter, BoardTaskLanes, focusTaskFilterAfterClear } from "@/shared/ui/TaskList";
import {
  type AllTasksSource,
  dependentCounts,
  loadEveryTask,
  overviewTargetBoards,
  taskSource,
  taskTitlesFromThreads,
} from "../model/allTasks";
import type { AllTasksViewProps } from "../model/taskDialog";
import BoardScopeMenu from "./BoardScopeMenu";
import "./AllTasksView.css";

// Every readable Task across the Space's Groups and Boards, read as the same
// four lanes a standalone Board uses. Cards keep their source; opening a card
// opens the Task card over this list, so the filters and scroll position stay
// where the reader left them.
export default function AllTasksView(props: AllTasksViewProps) {
  const [tasks, setTasks] = createSignal<TaskView[]>([]);
  const [titles, setTitles] = createSignal<Record<string, string>>({});
  const [complete, setComplete] = createSignal(false);
  const [loading, setLoading] = createSignal(true);
  const [error, setError] = createSignal<string | null>(null);
  const [filter, setFilter] = createSignal<TaskFilter>(noTaskFilter());
  const [filtersOpen, setFiltersOpen] = createSignal(false);
  const [restoreFocus, setRestoreFocus] = createSignal<string | null>(null);
  const [creating, setCreating] = createSignal(false);
  let generation = 0;
  let filterTrigger: HTMLButtonElement | undefined;
  let filterPanel: HTMLDivElement | undefined;

  onCleanup(() => {
    generation += 1;
  });

  const requestEntries = createMemo(() => taskRequestEntries(props.attention(), tasks()));
  const dependentsByTask = createMemo(() => dependentCounts(tasks()));
  const targets = createMemo(() => overviewTargetBoards(props.boards, props.account));
  const activeFilterCount = () => filter().tags.length + (filter().assignee === null ? 0 : 1);
  const filterActive = () => taskFilterActive(filter());
  const focusAfterFilterCleared = () => focusTaskFilterAfterClear(filterPanel, filterTrigger);

  // A Task's source is resolved from the readable records the page holds; a
  // container neither list names stays unnamed rather than guessed.
  const sources = createMemo(() => {
    const known = new Map<string, AllTasksSource | null>();
    for (const task of tasks()) {
      if (known.has(task.group)) continue;
      known.set(task.group, taskSource(task, props.boards, props.archivedBoards, props.groups));
    }
    return known;
  });
  const sourceOf = (task: TaskView): AllTasksSource | null => sources().get(task.group) ?? null;

  // Read every page of the Space's Task list. A newer read (an event or a
  // retry) wins; a late answer from an older read is dropped. A failed page
  // keeps the Tasks already shown and raises a recoverable Banner instead of
  // pretending the list is empty.
  async function load(): Promise<void> {
    const current = ++generation;
    try {
      const page = await loadEveryTask(props.commands);
      if (current !== generation) return;
      setTasks(page.tasks);
      setComplete(page.complete);
      setError(null);
      setLoading(false);
      const containers = [...new Set(page.tasks.map((task) => task.group))];
      const chunks = await Promise.all(
        containers.map(async (container) => {
          try {
            const answer = await props.commands.command("group_threads_list", {
              group: container,
            });
            return Array.isArray(answer) ? taskTitlesFromThreads(answer) : {};
          } catch {
            return {} as Record<string, string>;
          }
        }),
      );
      if (current !== generation) return;
      const merged: Record<string, string> = {};
      for (const chunk of chunks) Object.assign(merged, chunk);
      setTitles(merged);
    } catch (reason) {
      if (current !== generation) return;
      setError(messageFor(reason) || t("all.loadFailed"));
      setLoading(false);
    }
  }

  function retry(): void {
    setError(null);
    setLoading(tasks().length === 0);
    void load();
  }

  createEffect(
    () => [props.events(), props.openings()] as const,
    () => {
      void load();
    },
  );

  function openTask(task: TaskView): void {
    const preview = titles()[task.root_message] ?? titles()[task.thread];
    const initialTitle = preview !== undefined && preview.trim() !== "" ? preview : undefined;
    props.onOpenTask(task, {
      origin: "overview",
      ...(initialTitle === undefined ? {} : { initialTitle }),
      // The card's related-Task trail asks this same live closure whether a
      // related Task sits outside the filter the reader left behind; the
      // filter itself is never changed by opening or closing the card.
      outsideFilter: (taskId) =>
        taskFilterActive(filter()) &&
        !tasks().some((known) => known.task === taskId && taskMatchesFilter(known, filter())),
      onClosed: (taskId) => setRestoreFocus(taskId),
    });
  }

  function closeCreate(refresh: boolean): void {
    setCreating(false);
    if (refresh) void load();
  }

  const showLoading = () => loading() && tasks().length === 0 && error() === null;
  const showList = () => tasks().length > 0 || (!loading() && error() === null);

  return (
    <section class="all-tasks boards-page" data-all-tasks="" aria-label={t("all.title")}>
      <PageHeader
        class="all-tasks__head"
        measure="full"
        backClass="board-head__back"
        backLabel={t("chat.back")}
        onBack={props.onBack}
        actions={
          <div class="all-tasks__actions">
            <button
              type="button"
              class={`chip chip--button board-lanes__filter-toggle all-tasks__filter${
                filterActive() || filtersOpen() ? " is-active" : ""
              }`}
              aria-label={filterActive() ? t("task.filter.active") : t("task.filter.entry")}
              aria-expanded={filtersOpen() ? "true" : "false"}
              aria-controls="board-task-filter-panel"
              data-all-filter=""
              ref={(element) => {
                filterTrigger = element;
              }}
              onClick={() => setFiltersOpen((open) => !open)}
            >
              <Icon name="filter" size="sm" />
              <span>{filterActive() ? t("task.filter.active") : t("task.filter.entry")}</span>
              <Show when={activeFilterCount() > 0}>
                <Badge tone="accent" class="all-tasks__filter-count">
                  {activeFilterCount()}
                </Badge>
              </Show>
            </button>
            <Show when={targets().length > 0}>
              <Button
                variant="primary"
                icon="plus"
                class="board-new-task__full"
                data-all-new-task=""
                onClick={() => setCreating(true)}
              >
                {t("boards.newTask")}
              </Button>
              <IconButton
                icon="plus"
                label={t("boards.newTask")}
                variant="outline"
                shape="circle"
                class="board-new-task__compact"
                data-all-new-task=""
                onClick={() => setCreating(true)}
              />
            </Show>
          </div>
        }
      >
        <BoardScopeMenu
          label={t("all.title")}
          current={{ kind: "all" }}
          boards={props.boards}
          account={props.account}
          onAllTasks={() => {}}
          onOpenBoard={props.onOpenBoard}
          onManageBoards={props.onManageBoards}
        />
      </PageHeader>
      <BoardTaskFilter
        tasks={tasks()}
        bots={props.bots}
        filter={filter()}
        open={filtersOpen()}
        onOpenChange={setFiltersOpen}
        onFilterChange={setFilter}
        onFilterCleared={focusAfterFilterCleared}
        panelRef={(element) => {
          filterPanel = element;
        }}
      />
      <div class="all-tasks__body">
        <Show when={error()}>
          {(said) => (
            <Banner
              tone="error"
              class="all-tasks__banner"
              action={
                <Button variant="quiet" data-all-retry="" onClick={retry}>
                  {t("boards.retry")}
                </Button>
              }
            >
              {said()}
            </Banner>
          )}
        </Show>
        <Show when={showLoading()}>
          <LoadingState class="all-tasks__loading" label={t("common.loading")} />
        </Show>
        <Show when={!complete() && tasks().length > 0}>
          <Banner tone="info" class="all-tasks__banner" role="status">
            {t("all.partial", { count: tasks().length })}
          </Banner>
        </Show>
        <Show when={showList()}>
          <BoardTaskLanes
            tasks={tasks()}
            titles={titles()}
            bots={props.bots}
            filter={filter()}
            requestEntries={requestEntries()}
            dependentsByTask={dependentsByTask()}
            sourceOf={sourceOf}
            emptyTitle={t("all.empty")}
            emptyDescription={t("all.empty.text")}
            onFilterChange={setFilter}
            onFilterCleared={focusAfterFilterCleared}
            onOpen={openTask}
            restoreFocus={restoreFocus()}
            onFocusRestored={() => setRestoreFocus(null)}
          />
        </Show>
      </div>
      <Show when={creating()}>
        <TaskFormSheet
          mode="create"
          overview
          account={props.account}
          boards={props.boards}
          tasks={tasks()}
          titles={titles()}
          bots={props.bots}
          commands={props.commands}
          onClose={() => closeCreate(true)}
          onSaved={(result) => {
            setCreating(false);
            props.onTaskCreated?.(result);
            void load();
          }}
        />
      </Show>
    </section>
  );
}
