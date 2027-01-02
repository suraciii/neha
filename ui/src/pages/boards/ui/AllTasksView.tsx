import {
  createEffect,
  createMemo,
  createSignal,
  createTrackedEffect,
  Loading,
  onCleanup,
  Show,
  untrack,
} from "solid-js";
import type { BoardView, Group, TaskView, ThreadSummary } from "@/shared/api";
import { t } from "@/shared/i18n";
import { loadTaskThreadSummaries } from "@/shared/lib/chat";
import { createProcessList, runningProcessCountsByThread } from "@/shared/lib/computers";
import {
  canPostGroup,
  groupThreadRunSignals,
  isLiveInfoNotRunning,
  noTaskFilter,
  planPlainGroupReady,
  resolveTaskLiveInfo,
  type TaskFilter,
  type TaskLiveInfo,
  type TaskPermissions,
  taskBotOwner,
  taskDisplayTitle,
  taskFilterActive,
  taskFilterCount,
  taskMatchesFilter,
  taskPermissions,
  taskRequestEntries,
} from "@/shared/lib/domain";
import { messageFor } from "@/shared/lib/errors";
import { createNowTicker } from "@/shared/lib/interaction";
import Badge from "@/shared/ui/Badge";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import IconButton from "@/shared/ui/IconButton";
import PageHeader from "@/shared/ui/PageHeader";
import { LoadingState } from "@/shared/ui/Spinner";
import TaskFormSheet from "@/widgets/task-form-sheet";
import { BoardTaskFilter, BoardTaskLanes, focusTaskFilterAfterClear } from "@/widgets/task-lanes";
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
  const [archivedTasks, setArchivedTasks] = createSignal<TaskView[]>([]);
  const [archivedTasksLoaded, setArchivedTasksLoaded] = createSignal(false);
  const [archivedTasksLoading, setArchivedTasksLoading] = createSignal(false);
  const [archivedTasksError, setArchivedTasksError] = createSignal<string | null>(null);
  const [titles, setTitles] = createSignal<Record<string, string>>({});
  const [archivedTitles, setArchivedTitles] = createSignal<Record<string, string>>({});
  const [replyCounts, setReplyCounts] = createSignal<Record<string, number>>({});
  const [threadSummaries, setThreadSummaries] = createSignal<Record<string, ThreadSummary>>({});
  createTrackedEffect(() => {
    const store = props.workPlans;
    if (!store) return;
    store.seedTasks([...tasks(), ...archivedTasks()]);
    store.seedThreads(Object.values(threadSummaries()));
  });
  const [loadedThreadContainers, setLoadedThreadContainers] = createSignal<ReadonlySet<string>>(
    new Set(),
  );
  const [complete, setComplete] = createSignal(false);
  const [loading, setLoading] = createSignal(true);
  const [error, setError] = createSignal<string | null>(null);
  const [filter, setFilter] = createSignal<TaskFilter>(noTaskFilter());
  const [filtersOpen, setFiltersOpen] = createSignal(false);
  const [restoreFocus, setRestoreFocus] = createSignal<string | null>(null);
  const [creating, setCreating] = createSignal(false);
  const [editing, setEditing] = createSignal<{
    task: TaskView;
    group: BoardView | Group;
    thenSetReady?: boolean;
  } | null>(null);
  const settingReadyTasks = new Set<string>();
  const now = createNowTicker();
  let generation = 0;
  let archivedGeneration = 0;
  let archivedTitleGeneration = 0;
  let disposed = false;
  let filterTrigger: HTMLButtonElement | undefined;
  let filterPanel: HTMLDivElement | undefined;

  onCleanup(() => {
    disposed = true;
    generation += 1;
    archivedGeneration += 1;
    archivedTitleGeneration += 1;
  });

  const processList = createProcessList(props.commands, () => ({ all: true }));
  const runningProcessesByThread = createMemo(() =>
    runningProcessCountsByThread(processList.running()),
  );
  const requestEntries = createMemo(() => taskRequestEntries(props.attention(), tasks()));
  const dependentsByTask = createMemo(() => dependentCounts(tasks()));
  const targets = createMemo(() => overviewTargetBoards(props.boards, props.account));
  const writableGroups = createMemo(() =>
    props.groups.filter((known) => known.archived !== true && canPostGroup(known, props.account)),
  );
  const activeFilterCount = () => taskFilterCount(filter());
  const filterActive = () => taskFilterActive(filter());
  const filterLabel = () => (filterActive() ? t("task.filter.active") : t("task.filter.entry"));
  const focusAfterFilterCleared = () => focusTaskFilterAfterClear(filterPanel, filterTrigger);

  function taskSummaryOf(task: TaskView): ThreadSummary | undefined {
    const map = threadSummaries();
    return map[task.thread] ?? map[task.root_message];
  }

  function taskLiveOf(task: TaskView): TaskLiveInfo | null {
    const summary = taskSummaryOf(task);
    const group = containers().groups.get(task.group);
    const runSignals = groupThreadRunSignals(group, [task.thread, task.root_message]);
    return resolveTaskLiveInfo({
      task,
      summary,
      waiting: (requestEntries()[task.task]?.length ?? 0) > 0,
      groupActiveRun: runSignals.running,
      groupWaitingRun: runSignals.waiting,
      runningProcesses: Math.max(
        runningProcessesByThread().get(task.thread) ?? 0,
        runningProcessesByThread().get(task.root_message) ?? 0,
      ),
      liveSourcesReady:
        loadedThreadContainers().has(task.group) && summary !== undefined && processList.ready(),
      connectionUncertain: props.connectionUncertain === true,
    });
  }

  function isTaskNotRunning(task: TaskView): boolean {
    return isLiveInfoNotRunning(task, taskLiveOf(task), now());
  }

  const notRunningCount = createMemo(() => tasks().filter(isTaskNotRunning).length);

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

  // The readable container a Task belongs to, for its permission table and
  // edit form. A Board wins when both lists name the same id, matching the
  // card's source; an unknown container cannot authorize a write.
  const containers = createMemo(() => {
    const boards = new Map<string, BoardView>();
    for (const board of [...props.boards, ...props.archivedBoards]) {
      if (!boards.has(board.board)) boards.set(board.board, board);
    }
    const groups = new Map<string, Group>();
    for (const group of props.groups) {
      if (!groups.has(group.id)) groups.set(group.id, group);
    }
    return { boards, groups };
  });

  function containerOf(task: TaskView): BoardView | Group | null {
    const { boards, groups } = containers();
    return boards.get(task.group) ?? groups.get(task.group) ?? null;
  }

  function permissionsOf(task: TaskView): TaskPermissions | null {
    const board = containers().boards.get(task.group);
    const botOwner = taskBotOwner(task, props.bots);
    if (board !== undefined) {
      return taskPermissions({
        kind: "board",
        board,
        task,
        account: props.account,
        botOwner,
      });
    }
    const group = containers().groups.get(task.group);
    if (group === undefined) return null;
    return taskPermissions({
      kind: "group",
      group,
      task,
      account: props.account,
      botOwner,
    });
  }

  function sourceKind(task: TaskView): "board" | "group" | null {
    const source = sourceOf(task);
    if (source === null) return null;
    return source.icon === "users" ? "group" : "board";
  }

  // Without the page's own source callback, a Board source still opens through
  // the Board switcher while a Group source has no destination here.
  function openSource(task: TaskView): void {
    if (props.onOpenSource !== undefined) {
      props.onOpenSource(task);
      return;
    }
    if (sourceKind(task) === "board") props.onOpenBoard(task.group);
  }

  function canOpenSource(task: TaskView): boolean {
    const kind = sourceKind(task);
    if (kind === null) return false;
    return props.onOpenSource !== undefined || kind === "board";
  }

  function openEdit(task: TaskView): void {
    const container = containerOf(task);
    if (container === null) return;
    setEditing({ task, group: container });
  }

  async function setTaskReady(task: TaskView): Promise<void> {
    if (settingReadyTasks.has(task.task)) return;
    const board = containers().boards.get(task.group);
    const group = board === undefined ? containers().groups.get(task.group) : undefined;
    if (board?.archived === true || group?.archived === true) return;
    const plan = planPlainGroupReady(group, task, props.bots);
    if (plan.kind === "no_assignee") {
      setError(t("task.create.noAssignee"));
      return;
    }
    if (plan.kind === "pick_assignee") {
      if (!group) return;
      setError(null);
      setEditing({ task, group, thenSetReady: true });
      return;
    }
    let updatedAssignee = false;
    settingReadyTasks.add(task.task);
    setError(null);
    try {
      if (plan.kind === "assign_sole") {
        await props.commands.command("task_update", {
          task: task.task,
          assignee: plan.botId,
        });
        updatedAssignee = true;
      }
      await props.commands.command("task_set_state", { task: task.task, state: "ready" });
      if (!disposed) void load();
    } catch (reason) {
      if (!disposed) {
        if (updatedAssignee) void load({ preserveError: true });
        setError(messageFor(reason));
      }
    } finally {
      settingReadyTasks.delete(task.task);
    }
  }

  // Read every page of the Space's Task list. A newer read (an event or a
  // retry) wins; a late answer from an older read is dropped. A failed page
  // keeps the Tasks already shown and raises a recoverable Banner instead of
  // pretending the list is empty.
  async function load(options?: { preserveError?: boolean }): Promise<void> {
    const current = ++generation;
    try {
      const page = await loadEveryTask(props.commands);
      if (current !== generation) return;
      setTasks(page.tasks);
      setComplete(page.complete);
      if (options?.preserveError !== true) setError(null);
      setLoading(false);
      const containers = [...new Set(page.tasks.map((task) => task.group))];
      const chunks = await Promise.all(
        containers.map(async (container) => {
          const containerTasks = page.tasks.filter((task) => task.group === container);
          try {
            const answer = await loadTaskThreadSummaries(props.commands, container, containerTasks);
            const replies: Record<string, number> = {};
            const summaries: Record<string, ThreadSummary> = {};
            for (const item of answer) {
              replies[item.thread.id] = item.thread.reply_count;
              summaries[item.thread.id] = item;
            }
            return {
              container,
              ok: true,
              titles: taskTitlesFromThreads(answer),
              replies,
              summaries,
            };
          } catch {
            return {
              container,
              ok: false,
              titles: {} as Record<string, string>,
              replies: {} as Record<string, number>,
              summaries: {} as Record<string, ThreadSummary>,
            };
          }
        }),
      );
      if (current !== generation) return;
      const merged: Record<string, string> = {};
      const mergedReplies: Record<string, number> = {};
      const mergedSummaries: Record<string, ThreadSummary> = {};
      const okContainers = new Set<string>();
      for (const chunk of chunks) {
        Object.assign(merged, chunk.titles);
        Object.assign(mergedReplies, chunk.replies);
        Object.assign(mergedSummaries, chunk.summaries);
        if (chunk.ok) okContainers.add(chunk.container);
      }
      setTitles(merged);
      setReplyCounts(mergedReplies);
      setThreadSummaries(mergedSummaries);
      setLoadedThreadContainers(okContainers);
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

  async function loadArchivedTasks(force = false): Promise<void> {
    if (!force && (untrack(archivedTasksLoaded) || untrack(archivedTasksLoading))) return;
    const current = ++archivedGeneration;
    setArchivedTasksLoading(true);
    setArchivedTasksError(null);
    try {
      const answer = await props.commands.command("task_list", { archived: "only" });
      if (current !== archivedGeneration) return;
      const rows = Array.isArray(answer) ? (answer as TaskView[]) : [];
      setArchivedTasks(rows);
      setArchivedTasksLoaded(true);
      setArchivedTasksLoading(false);
      void loadArchivedTitles(rows);
    } catch (reason) {
      if (current !== archivedGeneration) return;
      setArchivedTasksError(messageFor(reason));
      setArchivedTasksLoading(false);
    }
  }

  // Archived Tasks without an explicit title borrow their archived Thread's
  // preview. Keep these in their own signal so active list refreshes never
  // overwrite them.
  async function loadArchivedTitles(tasks: TaskView[]): Promise<void> {
    const current = ++archivedTitleGeneration;
    const untitled = tasks.filter((task) => !task.title?.trim());
    if (untitled.length === 0) {
      setArchivedTitles({});
      return;
    }
    const groups = [...new Set(untitled.map((task) => task.group))];
    try {
      const chunks = await Promise.all(
        groups.map(async (group) => {
          try {
            const groupTasks = untitled.filter((task) => task.group === group);
            const answer = await loadTaskThreadSummaries(props.commands, group, groupTasks, true);
            return taskTitlesFromThreads(answer);
          } catch {
            return {} as Record<string, string>;
          }
        }),
      );
      if (current !== archivedTitleGeneration || disposed) return;
      const merged: Record<string, string> = {};
      for (const chunk of chunks) Object.assign(merged, chunk);
      setArchivedTitles(merged);
    } catch {
      if (current !== archivedTitleGeneration || disposed) return;
      setArchivedTitles({});
    }
  }

  createEffect(
    () => [props.events(), props.openings()] as const,
    () => {
      void load();
      if (untrack(archivedTasksLoaded)) void loadArchivedTasks(true);
    },
  );

  // Live Run or Subagent transitions on a Group already shown in the Task list
  // refresh the list's Thread summaries so live-activity cues track SSE without
  // reloading on mount or on unrelated Groups.
  const groupLiveSignatures = createMemo(() => {
    const signatures = new Map<string, string>();
    for (const group of props.groups) {
      const runs = (group.active_runs ?? [])
        .map((run) => `${run.run}:${run.status}:${run.thread_id ?? ""}`)
        .sort()
        .join(",");
      const background = (group.background ?? [])
        .map((item) => `${item.subagent}:${item.run}:${item.status}`)
        .sort()
        .join(",");
      signatures.set(group.id, `${runs}\0${background}`);
    }
    return signatures;
  });

  createEffect(groupLiveSignatures, (current, previous) => {
    if (previous === undefined) return;
    const relevantGroups = new Set(untrack(tasks).map((task) => task.group));
    for (const groupId of relevantGroups) {
      if (current.get(groupId) !== previous.get(groupId)) {
        void load();
        return;
      }
    }
  });

  function openTask(task: TaskView): void {
    const viewerIsAdmin = props.account.role === "owner" || props.account.role === "admin";
    const resolved = taskDisplayTitle(task, mergedTitles(), "", viewerIsAdmin);
    const initialTitle = resolved !== "" ? resolved : undefined;
    props.onOpenTask(task, {
      origin: "overview",
      ...(initialTitle === undefined ? {} : { initialTitle }),
      // The card's related-Task trail asks this same live closure whether a
      // related Task sits outside the filter the reader left behind; the
      // filter itself is never changed by opening or closing the card.
      outsideFilter: (taskId) =>
        taskFilterActive(filter()) &&
        !tasks().some(
          (known) => known.task === taskId && taskMatchesFilter(known, filter(), isTaskNotRunning),
        ),
      onClosed: (taskId) => setRestoreFocus(taskId),
    });
  }

  function closeCreate(refresh: boolean): void {
    setCreating(false);
    if (refresh) void load();
  }

  const showLoading = () => loading() && tasks().length === 0 && error() === null;
  const showList = () => tasks().length > 0 || (!loading() && error() === null);
  const mergedTitles = () => ({ ...archivedTitles(), ...titles() });
  const hasArchivedTasks = createMemo(
    () =>
      props.boards.some((board) => board.has_archived_tasks === true) ||
      props.archivedBoards.some((board) => board.has_archived_tasks === true) ||
      props.groups.some((group) => group.has_archived_tasks === true) ||
      archivedTasks().length > 0,
  );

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
            <IconButton
              icon="filter"
              variant="quiet"
              label={filterLabel()}
              class={`board-lanes__filter-toggle all-tasks__filter${
                filterActive() || filtersOpen() ? " is-active" : ""
              }`}
              ariaExpanded={filtersOpen()}
              ariaPressed={filterActive()}
              ariaControls="board-task-filter-panel"
              data-all-filter=""
              ref={(element) => {
                filterTrigger = element;
              }}
              badge={
                activeFilterCount() > 0 ? (
                  <Badge tone="accent" class="all-tasks__filter-count">
                    {activeFilterCount()}
                  </Badge>
                ) : undefined
              }
              onClick={() => setFiltersOpen((open) => !open)}
            />
            <Show when={targets().length > 0 || writableGroups().length > 0}>
              <IconButton
                icon="plus"
                variant="primary"
                label={t("boards.newTask")}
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
        />
      </PageHeader>
      <BoardTaskFilter
        tasks={tasks()}
        bots={props.bots}
        filter={filter()}
        notRunningCount={notRunningCount()}
        isTaskNotRunning={isTaskNotRunning}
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
            archivedTasks={archivedTasks()}
            archivedTasksLoaded={archivedTasksLoaded()}
            archivedTasksLoading={archivedTasksLoading()}
            archivedTasksError={archivedTasksError()}
            onLoadArchived={
              tasks().length > 0 || archivedTasksLoaded() || hasArchivedTasks()
                ? (force) => loadArchivedTasks(force)
                : undefined
            }
            titles={mergedTitles()}
            bots={props.bots}
            filter={filter()}
            requestEntries={requestEntries()}
            dependentsByTask={dependentsByTask()}
            threadReplyCountOf={(task) =>
              replyCounts()[task.thread] ?? replyCounts()[task.root_message] ?? 0
            }
            activeDraftRunOf={(task) => {
              const group = containers().groups.get(task.group);
              return (
                group?.active_runs.some(
                  (run) => run.thread_id === task.thread || run.thread_id === task.root_message,
                ) ?? false
              );
            }}
            liveOf={taskLiveOf}
            workPlanOf={(task) => {
              const store = props.workPlans;
              if (store?.hasSurface(task.group, task.thread)) {
                return store.summaryOf(task.group, task.thread);
              }
              return task.work_plan_summary ?? null;
            }}
            sourceOf={sourceOf}
            emptyTitle={t("all.empty")}
            emptyDescription={t("all.empty.text")}
            onFilterChange={setFilter}
            onFilterCleared={focusAfterFilterCleared}
            onOpen={openTask}
            account={props.account}
            commands={props.commands}
            permissionsOf={permissionsOf}
            onEdit={openEdit}
            onSetReady={(task) => setTaskReady(task)}
            onTaskChanged={() => {
              void load();
              if (archivedTasksLoaded()) void loadArchivedTasks(true);
            }}
            showOpenSource
            onOpenSource={openSource}
            canOpenSource={canOpenSource}
            restoreFocus={restoreFocus()}
            onFocusRestored={() => setRestoreFocus(null)}
          />
        </Show>
      </div>
      <Show when={creating()}>
        <Loading fallback={null}>
          <TaskFormSheet
            mode="create"
            overview
            account={props.account}
            groups={props.groups}
            boards={props.boards}
            tasks={tasks()}
            titles={mergedTitles()}
            bots={props.bots}
            commands={props.commands}
            onClose={() => closeCreate(true)}
            onSaved={(result) => {
              setCreating(false);
              props.onTaskCreated?.(result);
              void load();
            }}
          />
        </Loading>
      </Show>
      <Show when={editing()}>
        {(target) => (
          <Loading fallback={null}>
            <TaskFormSheet
              mode="edit"
              group={target().group}
              account={props.account}
              thenSetReady={target().thenSetReady}
              onPartialUpdate={() => {
                void load();
              }}
              task={target().task}
              tasks={tasks()}
              titles={mergedTitles()}
              bots={props.bots}
              commands={props.commands}
              onClose={() => setEditing(null)}
              onSaved={() => {
                setEditing(null);
                void load();
              }}
            />
          </Loading>
        )}
      </Show>
    </section>
  );
}
