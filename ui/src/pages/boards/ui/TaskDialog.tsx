import {
  createEffect,
  createMemo,
  createSignal,
  createTrackedEffect,
  createUniqueId,
  For,
  Loading,
  onCleanup,
  onSettled,
  Show,
  untrack,
} from "solid-js";
import { BotAvatar } from "@/entities/bot";
import type {
  BoardView,
  BotTombstone,
  FileSummary,
  Group,
  SendOutcome,
  TaskView,
  ThreadSummary,
  WorkPlanSummary,
} from "@/shared/api";
import {
  applyDictationRestore,
  DICTATION_WAVE_BAR_FACTORS,
  dictationBarHeight,
  dictationPolishEnabled,
  formatDictationTime,
  insertDictationText,
} from "@/shared/dictation";
import { locale, t } from "@/shared/i18n";
import {
  isTerminalTaskState,
  loadTaskThreadSummaries,
  type WorkProgressState,
  workPlanSummaryFromPlan,
  workProgressBriefs,
  workProgressStateOf,
} from "@/shared/lib/chat";
import { botDisplayName, createProcessList } from "@/shared/lib/computers";
import {
  buildThreadLink,
  canReadBoard,
  groupThreadRunSignals,
  isActiveTaskState,
  isLiveInfoNotRunning,
  planPlainGroupReady,
  resolveTaskLiveInfo,
  spaceExternalOrigin,
  type TaskSourceKind,
  type TaskTarget,
  taskDisplayTitle,
  taskExecutor,
  taskStalledAge,
  taskStateLabelKey,
  taskStateTone,
} from "@/shared/lib/domain";
import { localizedFailureCopy, messageFor } from "@/shared/lib/errors";
import { plainPreview } from "@/shared/lib/format";
import { createNowTicker, useComposerFit } from "@/shared/lib/interaction";
import Badge from "@/shared/ui/Badge";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import CopyLinkFeedback, { createCopyLinkFeedback } from "@/shared/ui/CopyLinkFeedback";
import DialogShell from "@/shared/ui/DialogShell";
import Icon from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import { type MenuCloseReason, MenuItem, MenuPanel, MenuSeparator } from "@/shared/ui/Menu";
import { LoadingState } from "@/shared/ui/Spinner";
import StatePill, { type PillState } from "@/shared/ui/StatePill";
import { WorkProgressList } from "@/shared/ui/WorkProgress";
import {
  createDictation,
  dictationFailureMessageKey,
  dictationNoticeMessageKey,
} from "@/shared/voice";
import { BackgroundProcessesPill } from "@/widgets/background-processes";
import { DeferredWakeBar } from "@/widgets/deferred-wake";
import PageViewer from "@/widgets/page-viewer";
import TaskFormSheet from "@/widgets/task-form-sheet";
import {
  type TaskMenuActionId,
  type TaskMenuGroups,
  TaskStateHistory,
  taskMenuGroups,
} from "@/widgets/task-lanes";
import { boardCommandError } from "../model/errors";
import type { TaskDialogProps } from "../model/taskDialog";
import { taskDraftKey, taskPermissions, taskTargetKey } from "../model/taskDialogData";
import TaskThread from "./TaskThread";
import "./TaskDialog.css";

interface TrailEntry {
  target: TaskTarget;
  // Where the reader was reading in this Target before following a relation.
  scroll: number;
  // The Task link the reader followed out of this Target, to focus on return.
  focusTask?: string;
}

interface TaskDictationRestore {
  key: string;
  start: number;
  end: number;
  inserted: string;
  rawText: string;
  value: string;
}

// One Task card over whichever list the reader came from. The dialog owns its
// own related-Task trail, page layer, reply drafts, and action controls; the
// shell owns opening, closing, and the one history step for the root Task.
export default function TaskDialog(props: TaskDialogProps) {
  const titleId = createUniqueId();
  const menuId = createUniqueId();

  const [trail, setTrail] = createSignal<TrailEntry[]>([{ target: props.target, scroll: 0 }]);
  const [rootFocusMessage, setRootFocusMessage] = createSignal<string | null>(
    props.focusMessage ?? null,
  );
  createEffect(
    () => props.focusMessage ?? null,
    (message) => {
      setRootFocusMessage(message);
    },
  );
  const [tasks, setTasks] = createSignal<TaskView[]>([]);
  const [titles, setTitles] = createSignal<Record<string, string>>({});
  const [archivedTitles, setArchivedTitles] = createSignal<Record<string, string>>({});
  const [threadSummaries, setThreadSummaries] = createSignal<Record<string, ThreadSummary>>({});
  const [files, setFiles] = createSignal<Record<string, FileSummary>>({});
  const [tasksError, setTasksError] = createSignal<string | null>(null);
  const [task, setTask] = createSignal<TaskView | null>(initialSnapshot());
  const [readError, setReadError] = createSignal<string | null>(null);
  const [containerLost, setContainerLost] = createSignal(false);
  const [verifiedBoard, setVerifiedBoard] = createSignal<{
    container: string;
    board: BoardView;
  } | null>(null);
  const [verificationError, setVerificationError] = createSignal<{
    container: string;
    message: string;
  } | null>(null);
  const [actionError, setActionError] = createSignal<string | null>(null);
  const [taskBusy, setTaskBusy] = createSignal(false);
  const [menuOpen, setMenuOpen] = createSignal(false);
  const copyLinkFeedback = createCopyLinkFeedback();
  const [editing, setEditing] = createSignal(false);
  const [editThenSetReady, setEditThenSetReady] = createSignal(false);
  const [cancelArmed, setCancelArmed] = createSignal(false);
  const [completeArmed, setCompleteArmed] = createSignal(false);
  const now = createNowTicker();

  function closeEdit() {
    setEditing(false);
    setEditThenSetReady(false);
  }
  const [page, setPage] = createSignal<string | null>(null);
  const [refreshTick, setRefreshTick] = createSignal(0);
  const [threadRefresh, setThreadRefresh] = createSignal(0);
  const [retryNonce, setRetryNonce] = createSignal(0);

  // Plain reply drafts live per account, source, and Thread for this dialog's
  // lifetime. They never hold Card answers or credentials.
  const drafts = new Map<string, string>();
  const [draftVersion, setDraftVersion] = createSignal(0);
  const [sendingKeys, setSendingKeys] = createSignal<Record<string, boolean>>({});
  const [sendErrors, setSendErrors] = createSignal<Record<string, string>>({});

  let taskGeneration = 0;
  let tasksGeneration = 0;
  let titlesGeneration = 0;
  let progressGeneration = 0;
  let archivedTitleGeneration = 0;
  let filesGeneration = 0;
  let verificationGeneration = 0;
  let shownTaskKey = "";
  let shownContainerKey = "";
  let lastRootKey = taskTargetKey(props.target);
  let initialTaskConsumed = false;
  const [titlesLoaded, setTitlesLoaded] = createSignal(false);
  const [progressFailedKey, setProgressFailedKey] = createSignal<string | null>(null);
  const [progressRetry, setProgressRetry] = createSignal(0);
  const progressAttempted = new Set<string>();
  const progressInFlight = new Set<string>();
  let suppressBackdrop = false;
  let panelEl: HTMLDivElement | undefined;
  let scrollEl: HTMLDivElement | undefined;
  let moreTrigger: HTMLButtonElement | undefined;
  let replyInput: HTMLTextAreaElement | undefined;
  const [fitForm, setFitForm] = createSignal<HTMLFormElement>();
  const [fitInput, setFitInput] = createSignal<HTMLTextAreaElement>();
  let pageTrigger: HTMLElement | null = null;
  let pendingRestore: { targetKey: string; taskId: string; scroll: number } | null = null;
  let suppressCloseClick = false;

  const currentEntry = () => trail().at(-1) ?? { target: props.target, scroll: 0 };
  const currentTarget = () => currentEntry().target;
  const containerId = () => currentTarget().container;
  const currentContainer = createMemo(() => currentTarget().container);
  createEffect(
    () => [task()?.thread ?? null, props.onActiveThreadChange] as const,
    ([thread, report]) => {
      if (!report) return;
      report(thread);
      return () => report(null);
    },
  );

  const listedBoard = () => props.boards.find((known) => known.board === containerId()) ?? null;
  const listedGroup = () => props.groups.find((known) => known.id === containerId()) ?? null;
  const fetchedBoard = () => {
    const known = verifiedBoard();
    return known !== null && known.container === containerId() ? known.board : null;
  };

  // A Task's source list may not be loaded yet (for example All Tasks opened
  // while board_list failed). Resolve the container from the live lists first,
  // then from a verified board_show answer, and never trust the initial kind.
  const resolveContainer = ():
    | { kind: "board"; board: BoardView }
    | { kind: "group"; group: Group }
    | { kind: "verifying" }
    | { kind: "missing"; error: string } => {
    const boardNow = listedBoard();
    if (boardNow !== null) return { kind: "board", board: boardNow };
    const groupNow = listedGroup();
    if (groupNow !== null) return { kind: "group", group: groupNow };
    const fetched = fetchedBoard();
    if (fetched !== null) return { kind: "board", board: fetched };
    const failed = verificationError();
    if (failed !== null && failed.container === containerId()) {
      return { kind: "missing", error: failed.message };
    }
    return { kind: "verifying" };
  };
  const board = (): BoardView | null => {
    const resolved = resolveContainer();
    return resolved.kind === "board" ? resolved.board : null;
  };
  const group = (): Group | null => {
    const resolved = resolveContainer();
    return resolved.kind === "group" ? resolved.group : null;
  };
  const resolvedKind = (): TaskSourceKind | null => {
    const resolved = resolveContainer();
    return resolved.kind === "board" || resolved.kind === "group" ? resolved.kind : null;
  };
  const kind = (): TaskSourceKind => resolvedKind() ?? currentTarget().kind;
  const resolvedTarget = (): TaskTarget => {
    const target = currentTarget();
    const kindNow = resolvedKind();
    return kindNow === null || kindNow === target.kind ? target : { ...target, kind: kindNow };
  };
  const containerReady = () => {
    const resolved = resolveContainer();
    if (resolved.kind === "board") return canReadBoard(resolved.board, props.account);
    return resolved.kind === "group";
  };
  const containerName = () => {
    const resolved = resolveContainer();
    if (resolved.kind === "board") return resolved.board.name;
    if (resolved.kind === "group") return resolved.group.name;
    return "";
  };
  const containerArchived = () => {
    const resolved = resolveContainer();
    if (resolved.kind === "board") return resolved.board.archived === true;
    if (resolved.kind === "group") return resolved.group.archived === true;
    return false;
  };
  const deletedBots = (): BotTombstone[] => {
    const resolved = resolveContainer();
    if (resolved.kind === "board") return resolved.board.deleted_bots ?? [];
    if (resolved.kind === "group") return resolved.group.deleted_bots ?? [];
    return [];
  };
  const containerError = () => {
    const resolved = resolveContainer();
    if (resolved.kind === "board") {
      return canReadBoard(resolved.board, props.account) ? null : t("boards.dialog.unavailable");
    }
    if (resolved.kind === "group") return null;
    if (resolved.kind === "missing") return resolved.error;
    return null;
  };
  const boardsForPages = () => {
    const resolved = resolveContainer();
    if (resolved.kind !== "board") return props.boards;
    if (props.boards.some((known) => known.board === resolved.board.board)) return props.boards;
    return [...props.boards, resolved.board];
  };
  const blockingError = () => {
    const missing = containerError();
    if (missing !== null) return missing;
    if (readError() !== null) return readError();
    if (containerLost()) return t("boards.dialog.unavailable");
    return null;
  };

  const shownTask = () => {
    if (!containerReady() || readError() !== null || containerLost()) return null;
    const current = task();
    const target = currentTarget();
    if (current !== null && current.task === target.task && current.group === target.container) {
      return current;
    }
    return snapshotFor(target);
  };
  const shownTaskHidden = createMemo(() => shownTask() === null);
  createEffect(
    () => [currentTarget().task, shownTaskHidden()] as const,
    () => {
      copyLinkFeedback.clear();
    },
  );
  const permissions = createMemo(() => {
    const current = shownTask();
    const kindNow = resolvedKind();
    if (current === null || kindNow === null || !containerReady()) return null;
    const executor = taskExecutor(current);
    const activeBot = executor === null ? undefined : props.bots.find((bot) => bot.id === executor);
    return taskPermissions({
      kind: kindNow,
      board: board(),
      group: group(),
      task: current,
      account: props.account,
      botOwner: activeBot?.owner ?? null,
    });
  });
  const taskSummary = () => {
    const current = shownTask();
    if (current === null) return undefined;
    const summaries = threadSummaries();
    return summaries[current.thread] ?? summaries[current.root_message];
  };
  const taskProcesses = createProcessList(props.commands, () => {
    const current = shownTask();
    return current === null ? null : { chat: containerId(), thread: current.thread };
  });
  const taskRunSignals = createMemo(() => {
    const current = shownTask();
    if (current === null) return { waiting: false, running: false };
    return groupThreadRunSignals(group(), [current.thread, current.root_message]);
  });
  const taskLive = createMemo(() => {
    const current = shownTask();
    if (current === null) return null;
    const summary = taskSummary();
    const runSignals = taskRunSignals();
    return resolveTaskLiveInfo({
      task: current,
      summary,
      waiting: runSignals.waiting,
      groupActiveRun: runSignals.running,
      runningProcesses: taskProcesses.running().length,
      liveSourcesReady: summary !== undefined && taskProcesses.ready(),
      connectionUncertain: props.connectionUncertain === true,
    });
  });
  const taskHasActiveExecution = () => {
    const current = shownTask();
    if (current === null) return false;
    const summary = taskSummary();
    return (
      current.active_run !== null ||
      taskRunSignals().running ||
      summary?.status === "working" ||
      taskProcesses.running().length > 0 ||
      (summary?.background ?? []).some(
        (item) => item.status === "running" || item.status === "queued",
      )
    );
  };
  const taskRecovery = createMemo(() => {
    const current = shownTask();
    if (current !== null && current.state === "paused") {
      return {
        icon: "pause" as const,
        label: t("task.state.paused"),
        tone: "normal" as const,
        actionTone: "quiet" as const,
      };
    }
    if (current === null || current.state !== "in_progress") return null;
    const live = taskLive();
    if (live === null) return null;
    if (live.activity === "failed") {
      return {
        icon: "alert" as const,
        label: t("boards.task.failed"),
        tone: "danger" as const,
        actionTone: "primary" as const,
      };
    }
    if (live.activity === "idle" && isLiveInfoNotRunning(current, live, now())) {
      const age = taskStalledAge(live.lastActivity, now(), locale());
      return {
        icon: "clock" as const,
        label: age ? t("boards.task.notRunningAt", { time: age }) : t("boards.task.notRunning"),
        tone: "normal" as const,
        actionTone: "quiet" as const,
      };
    }
    return null;
  });
  const taskLiveWord = createMemo(() => {
    const current = shownTask();
    if (current === null || !isActiveTaskState(current.state)) return null;
    if (taskRecovery() !== null) return null;
    const live = taskLive();
    if (live === null) return null;
    if (live.activity === "failed") {
      return {
        icon: "alert" as const,
        label: t("boards.task.failed"),
        tone: "danger" as const,
      };
    }
    if (live.activity === "idle") {
      if (!isLiveInfoNotRunning(current, live, now())) {
        return { icon: undefined, label: t("task.state.in_progress"), tone: "normal" as const };
      }
      const age = taskStalledAge(live.lastActivity, now(), locale());
      return {
        icon: "clock" as const,
        label: age ? t("boards.task.notRunningAt", { time: age }) : t("boards.task.notRunning"),
        tone: "normal" as const,
      };
    }
    if (live.activity === "waiting" || taskHasActiveExecution()) {
      return {
        icon: "play" as const,
        label: t("group.directory.working"),
        tone: "normal" as const,
      };
    }
    return { icon: undefined, label: t("task.state.in_progress"), tone: "normal" as const };
  });
  const taskContinueTarget = () => {
    const current = shownTask();
    if (current === null) return null;
    const botId = taskExecutor(current);
    if (botId === null) return null;
    const known = props.bots.find((bot) => bot.id === botId);
    return known === undefined
      ? null
      : { id: known.id, name: botDisplayName(known, props.bots, []) };
  };

  function initialSnapshot(): TaskView | null {
    const initial = props.initialTask;
    if (
      initial !== null &&
      initial !== undefined &&
      initial.task === props.target.task &&
      initial.group === props.target.container
    ) {
      return initial;
    }
    return null;
  }

  function snapshotFor(target: TaskTarget): TaskView | null {
    const initial = props.initialTask;
    if (
      !initialTaskConsumed &&
      initial !== null &&
      initial !== undefined &&
      initial.task === target.task &&
      initial.group === target.container
    ) {
      return initial;
    }
    return (
      tasks().find((known) => known.task === target.task && known.group === target.container) ??
      null
    );
  }

  function titleForTarget(target: TaskTarget): string {
    const current = shownTask();
    const list = mergedTitles();
    const viewerIsAdmin = props.account.role === "owner" || props.account.role === "admin";
    if (current !== null && current.task === target.task && current.group === target.container) {
      const resolved = taskDisplayTitle(current, list, "", viewerIsAdmin);
      if (resolved !== "") return resolved;
    }
    const known = tasks().find(
      (entry) => entry.task === target.task && entry.group === target.container,
    );
    const preview = taskDisplayTitle(
      { root_message: known?.root_message ?? target.thread, thread: target.thread },
      list,
      "",
      viewerIsAdmin,
    );
    if (preview !== "") return preview;
    if (taskTargetKey(target) === taskTargetKey(props.target)) {
      const initial = props.initialTitle?.trim();
      if (initial !== undefined && initial !== "") {
        const copy = localizedFailureCopy(initial, undefined, locale(), viewerIsAdmin);
        return copy === null ? initial : t(copy.key, copy.params);
      }
    }
    return "";
  }
  const mergedTitles = () => ({ ...archivedTitles(), ...titles() });
  const heroTitle = () => titleForTarget(currentTarget()) || t("boards.task.untitled");

  const workPlanSummary = (): WorkPlanSummary | null => {
    const current = shownTask();
    if (current === null) return null;
    const store = props.workPlans;
    if (store?.hasSurface(current.group, current.thread)) {
      return store.summaryOf(current.group, current.thread);
    }
    const summary = taskSummary();
    if (summary?.work_plan) return workPlanSummaryFromPlan(summary.work_plan);
    return current.work_plan_summary ?? summary?.thread.work_plan_summary ?? null;
  };
  const workPlanVisible = () => {
    const summary = workPlanSummary();
    return summary !== null && summary.total > 0 ? summary : null;
  };
  const workPlanEntries = () => {
    const current = shownTask();
    if (current === null) return null;
    const store = props.workPlans;
    if (store?.hasSurface(current.group, current.thread)) {
      return store.planOf(current.group, current.thread)?.entries ?? null;
    }
    return taskSummary()?.work_plan?.entries ?? null;
  };
  const workPlanNeeds = createMemo(() => {
    const current = shownTask();
    if (current === null || current.needs.length === 0) return [];
    const unfinished: TaskView[] = [];
    for (const id of current.needs) {
      const found = tasks().find((candidate) => candidate.task === id);
      if (found && found.state !== "completed") unfinished.push(found);
    }
    return unfinished;
  });
  const workPlanWaitingOn = () => workPlanNeeds().length;
  const workPlanWaitingTitle = () => {
    const first = workPlanNeeds()[0];
    if (!first) return null;
    const viewerIsAdmin = props.account.role === "owner" || props.account.role === "admin";
    return taskDisplayTitle(first, mergedTitles(), "", viewerIsAdmin) || null;
  };
  const workPlanState = (): WorkProgressState => {
    const current = shownTask();
    const live = taskLive();
    return workProgressStateOf({
      surface: "task",
      taskState: current?.state ?? null,
      archived: containerArchived() || current?.archived_at != null,
      activeRun: current?.active_run != null || live?.activity === "running",
      waitingOn: workPlanWaitingOn(),
    });
  };
  const workPlanWhy = () => {
    const current = shownTask();
    if (current === null) return "";
    const reason = current.state_reason?.trim() ?? "";
    if (reason !== "") return reason;
    const summary = workPlanSummary();
    const state = workPlanState();
    if (!summary || state !== "waiting" || workPlanWaitingOn() === 0) return "";
    return workProgressBriefs({
      summary,
      state,
      waitingOn: workPlanWaitingOn(),
      waitingTitle: workPlanWaitingTitle(),
      now: now(),
    }).long;
  };
  function progressKeyFor(id: string, task: TaskView): string {
    return `${id}\u0000${task.thread}\u0000${task.work_plan_summary?.updated_at ?? ""}`;
  }
  const progressFailed = () => {
    const current = shownTask();
    if (current === null || current.work_plan_summary === undefined || workPlanEntries() !== null) {
      return false;
    }
    return progressFailedKey() === progressKeyFor(containerId(), current);
  };
  function retryProgress() {
    const current = shownTask();
    if (current === null) return;
    const key = progressKeyFor(containerId(), current);
    progressAttempted.delete(key);
    setProgressFailedKey(null);
    setProgressRetry((value) => value + 1);
  }
  createTrackedEffect(() => {
    const store = props.workPlans;
    if (!store) return;
    const current = shownTask();
    store.seedTasks(current === null ? tasks() : [...tasks(), current]);
    store.seedThreads(Object.values(threadSummaries()));
  });
  createTrackedEffect(() => {
    const ready = containerReady();
    const id = containerId();
    const current = shownTask();
    const commands = props.commands;
    progressRetry();
    if (!ready || current === null || !titlesLoaded()) return;
    if (workPlanEntries() !== null) return;
    const summary = current.work_plan_summary;
    if (summary === undefined || summary.total <= 0) return;
    const known =
      untrack(threadSummaries)[current.thread] ?? untrack(threadSummaries)[current.root_message];
    if (known?.work_plan !== undefined) return;
    const key = progressKeyFor(id, current);
    if (progressAttempted.has(key) || progressInFlight.has(key)) return;
    void ensureThreadProgress(id, current, key, commands);
  });

  function userName(id: string | null | undefined): string {
    if (id === null || id === undefined) return t("group.member");
    return props.users.find((known) => known.id === id)?.display_name ?? t("group.member");
  }

  function botIdentity() {
    const current = shownTask();
    if (current === null) return null;
    const id = taskExecutor(current);
    if (id === null) return { name: t("task.unassigned"), picture: null, known: false };
    const known = props.bots.find((bot) => bot.id === id);
    if (known !== undefined) {
      return {
        name: botDisplayName(known, props.bots, []),
        picture: known.picture,
        known: true,
      };
    }
    const deleted = deletedBots().find((bot) => bot.bot === id);
    return {
      name: deleted
        ? t("group.botDeleted", { name: deleted.name })
        : t("boards.task.botUnavailable"),
      picture: null,
      known: false,
    };
  }

  function taskPillState(state: TaskView["state"]): PillState {
    switch (taskStateTone(state)) {
      case "success":
        return "connected";
      case "danger":
        return state === "blocked" ? "attention" : "failed";
      case "warning":
        return "attention";
      default:
        return "idle";
    }
  }

  async function loadTask(target: TaskTarget, current: number, commands = props.commands) {
    initialTaskConsumed = true;
    try {
      const answer = await commands.command("task_show", { task: target.task });
      if (current !== taskGeneration) return;
      if (untrack(() => taskTargetKey(currentTarget())) !== taskTargetKey(target)) return;
      if (
        !untrack(() => containerReady()) ||
        answer.task !== target.task ||
        answer.group !== target.container
      ) {
        setTask(null);
        setReadError(t("boards.dialog.unavailable"));
        return;
      }
      setTask(answer);
      setReadError(null);
      setContainerLost(false);
    } catch (reason) {
      if (current !== taskGeneration) return;
      if (untrack(() => taskTargetKey(currentTarget())) !== taskTargetKey(target)) return;
      setTask(null);
      setReadError(messageFor(reason));
    }
  }

  async function loadTasks(
    kindNow: TaskSourceKind,
    id: string,
    commands = props.commands,
  ): Promise<TaskView[] | null> {
    const current = ++tasksGeneration;
    try {
      const answer =
        kindNow === "board"
          ? await commands.command("task_list", { board: id })
          : await commands.command("task_list", { group: id });
      if (current !== tasksGeneration) return null;
      if (untrack(() => containerId()) !== id || untrack(() => kind()) !== kindNow) return null;
      const rows = Array.isArray(answer) ? (answer as TaskView[]) : [];
      setTasks(rows);
      setTasksError(null);
      return rows;
    } catch {
      if (current !== tasksGeneration) return null;
      if (untrack(() => containerId()) !== id || untrack(() => kind()) !== kindNow) return null;
      setTasks([]);
      setTasksError(t("boards.dialog.tasksUnavailable"));
      return null;
    }
  }

  async function loadTitles(id: string, tasks: readonly TaskView[], commands = props.commands) {
    const current = ++titlesGeneration;
    if (untrack(() => containerId()) !== id) return;
    try {
      const rows = await loadTaskThreadSummaries(commands, id, tasks);
      if (current !== titlesGeneration) return;
      if (untrack(() => containerId()) !== id) return;
      const next: Record<string, string> = {};
      const nextSummaries: Record<string, ThreadSummary> = {};
      for (const summary of rows) {
        nextSummaries[summary.thread.id] = summary;
        const preview = plainPreview(summary.thread.preview ?? "");
        if (preview.trim() !== "") next[summary.thread.id] = preview;
      }
      setTitles(next);
      setThreadSummaries(nextSummaries);
      props.workPlans?.seedThreads(rows);
      setTitlesLoaded(true);
    } catch {
      // Thread previews only name Tasks; the card keeps its neutral fallback.
      if (current === titlesGeneration && untrack(() => containerId()) === id) {
        setTitlesLoaded(true);
      }
    }
  }

  async function ensureThreadProgress(
    id: string,
    task: TaskView,
    key: string,
    commands = props.commands,
  ) {
    if (progressInFlight.has(key)) return;
    progressInFlight.add(key);
    const generation = progressGeneration;
    const store = props.workPlans;
    const token = store?.beginRead(id, task.thread) ?? null;
    try {
      const answer = await commands.command("group_threads_list", {
        group: id,
        threads: [task.thread],
        archived: "include",
      });
      if (generation !== progressGeneration) return;
      if (untrack(() => containerId()) !== id) return;
      progressAttempted.add(key);
      const found = Array.isArray(answer)
        ? (answer as ThreadSummary[]).find((entry) => entry.thread.id === task.thread)
        : undefined;
      if (!found) {
        setProgressFailedKey(key);
        return;
      }
      setThreadSummaries((current) => ({ ...current, [found.thread.id]: found }));
      if (store && token) {
        store.applyRead(token, {
          plan: found.work_plan ?? null,
          summary: found.thread.work_plan_summary ?? null,
        });
      }
      const resolved = store ? store.planOf(id, task.thread) : (found.work_plan ?? null);
      if (!resolved) {
        setProgressFailedKey(key);
      } else if (progressFailedKey() === key) {
        setProgressFailedKey(null);
      }
    } catch {
      if (generation === progressGeneration) setProgressFailedKey(key);
    } finally {
      progressInFlight.delete(key);
    }
  }

  async function loadArchivedTitles(
    id: string,
    tasks: readonly TaskView[],
    commands = props.commands,
  ) {
    const current = ++archivedTitleGeneration;
    if (untrack(() => containerId()) !== id) return;
    try {
      const rows = await loadTaskThreadSummaries(commands, id, tasks, true);
      if (current !== archivedTitleGeneration) return;
      if (untrack(() => containerId()) !== id) return;
      const next: Record<string, string> = {};
      for (const summary of rows) {
        const preview = plainPreview(summary.thread.preview ?? "");
        if (preview.trim() !== "") next[summary.thread.id] = preview;
      }
      setArchivedTitles(next);
    } catch {
      if (current !== archivedTitleGeneration) return;
      if (untrack(() => containerId()) !== id) return;
      setArchivedTitles({});
    }
  }

  async function loadFiles(id: string, commands = props.commands) {
    const current = ++filesGeneration;
    try {
      const rows = await commands.command("file_list", { chat: id });
      if (current !== filesGeneration) return;
      if (untrack(() => containerId()) !== id) return;
      setFiles(
        Object.fromEntries(
          (Array.isArray(rows) ? rows : []).map((file) => [file.id, file] as const),
        ),
      );
    } catch {
      if (current !== filesGeneration) return;
      if (untrack(() => containerId()) !== id) return;
      setFiles({});
    }
  }

  // A different root Task (a new open while the dialog stays mounted) resets
  // the internal reading state, page layer, menu, and edit form.
  createEffect(
    () => ({ key: taskTargetKey(props.target), target: props.target }),
    ({ key, target }) => {
      if (key === lastRootKey) return;
      lastRootKey = key;
      pendingRestore = null;
      setRootFocusMessage(props.focusMessage ?? null);
      taskGeneration += 1;
      tasksGeneration += 1;
      titlesGeneration += 1;
      progressGeneration += 1;
      archivedTitleGeneration += 1;
      filesGeneration += 1;
      progressAttempted.clear();
      progressInFlight.clear();
      setProgressFailedKey(null);
      setProgressRetry(0);
      setTitlesLoaded(false);
      shownTaskKey = "";
      shownContainerKey = "";
      initialTaskConsumed = false;
      setTrail([{ target, scroll: 0 }]);
      setPage(null);
      pageTrigger = null;
      setMenuOpen(false);
      closeEdit();
      setCancelArmed(false);
      setCompleteArmed(false);
      setTask(null);
      setReadError(null);
      setContainerLost(false);
      setActionError(null);
      setTaskBusy(false);
      setTasks([]);
      setTitles({});
      setArchivedTitles({});
      setThreadSummaries({});
      setFiles({});
      setTasksError(null);
      drafts.clear();
      setDraftVersion((value) => value + 1);
      setSendingKeys({});
      setSendErrors({});
      setRefreshTick((value) => value + 1);
      setThreadRefresh((value) => value + 1);
      queueMicrotask(() => {
        if (scrollEl) scrollEl.scrollTop = 0;
        focusPanel();
      });
    },
  );

  // The container's readable Task list, previews, and Files. They are read
  // once per container and refreshed with the record, never per Task.
  createEffect(
    () => ({
      ready: containerReady(),
      kindNow: kind(),
      id: containerId(),
      events: props.events(),
      refresh: refreshTick(),
      retry: retryNonce(),
      commands: props.commands,
    }),
    ({ ready, kindNow, id, commands }) => {
      if (!ready) {
        tasksGeneration += 1;
        titlesGeneration += 1;
        progressGeneration += 1;
        archivedTitleGeneration += 1;
        filesGeneration += 1;
        progressAttempted.clear();
        progressInFlight.clear();
        setProgressFailedKey(null);
        setProgressRetry(0);
        setTitlesLoaded(false);
        shownContainerKey = "";
        setTasks([]);
        setTitles({});
        setArchivedTitles({});
        setThreadSummaries({});
        setFiles({});
        setTasksError(null);
        return;
      }
      const key = `${kindNow}\u0000${id}`;
      if (key !== shownContainerKey) {
        shownContainerKey = key;
        setTasks([]);
        setTitles({});
        progressGeneration += 1;
        progressAttempted.clear();
        progressInFlight.clear();
        setProgressFailedKey(null);
        setProgressRetry(0);
        setTitlesLoaded(false);
        archivedTitleGeneration += 1;
        setArchivedTitles({});
        setThreadSummaries({});
        setFiles({});
        setTasksError(null);
      }
      // Titles come from the Threads the loaded Tasks reference, so the Task
      // list lands first.
      void loadTasks(kindNow, id, commands).then((rows) => {
        if (rows === null) return;
        void loadTitles(id, rows, commands);
      });
      void loadFiles(id, commands);
    },
  );

  // The authoritative Task snapshot. A snapshot paints the first frame; the
  // read that lands after it always wins, and a failed read clears the card
  // rather than keeping stale content.
  createEffect(
    () => ({
      target: currentTarget(),
      ready: containerReady(),
      unavailable: containerError() !== null,
      events: props.events(),
      refresh: refreshTick(),
      retry: retryNonce(),
      commands: props.commands,
    }),
    ({ target, ready, unavailable, commands }) => {
      const key = taskTargetKey(target);
      if (!ready) {
        taskGeneration += 1;
        if (unavailable) {
          setTask(null);
          setReadError(null);
          setContainerLost(true);
        } else if (key !== shownTaskKey) {
          // A new Target while its container is still being verified starts
          // from its own snapshot; the same Target keeps its last read state
          // so a refused Board cannot flash back into view between checks.
          shownTaskKey = key;
          setTask(untrack(() => snapshotFor(target)));
          setReadError(null);
        }
        return;
      }
      if (key !== shownTaskKey) {
        shownTaskKey = key;
        setTask(untrack(() => snapshotFor(target)));
        setReadError(null);
      }
      const current = ++taskGeneration;
      void loadTask(target, current, commands);
    },
  );

  // An archived Task without an explicit title borrows its archived Thread's
  // preview; keep it in its own signal so active title refreshes never erase it.
  createEffect(
    () => {
      const current = shownTask();
      return [
        containerReady(),
        containerId(),
        current !== null && current.archived_at != null && !current.title?.trim(),
        props.commands,
      ] as const;
    },
    ([ready, id, untitledArchived, commands]) => {
      if (!ready || !untitledArchived) {
        archivedTitleGeneration += 1;
        setArchivedTitles({});
        return;
      }
      const currentTask = untrack(shownTask);
      const listed = untrack(tasks);
      const referenced =
        currentTask === null || listed.some((task) => task.task === currentTask.task)
          ? listed
          : [...listed, currentTask];
      void loadArchivedTitles(id, referenced, commands);
    },
  );

  // When neither list knows the container yet, ask the Space whether it is a
  // readable Board instead of trusting the initial TaskTarget.kind. The result
  // is live state: late lists, record events, and Retry all resolve it again.
  createEffect(
    () => {
      const container = currentContainer();
      const boardNow = props.boards.find((known) => known.board === container) ?? null;
      const groupNow = props.groups.find((known) => known.id === container) ?? null;
      const account = props.account;
      props.events();
      retryNonce();
      const commands = props.commands;
      return {
        container,
        listedBoardNow: boardNow,
        listedGroupNow: groupNow,
        account,
        commands,
      };
    },
    ({ container, listedBoardNow, listedGroupNow, account, commands }) => {
      const current = ++verificationGeneration;
      if (listedBoardNow !== null || listedGroupNow !== null) {
        setVerificationError(null);
        setVerifiedBoard(null);
        return;
      }
      // Keep the last refusal on screen while the Space is asked again: a
      // cleared error in the gap would revive the stale Task snapshot for a
      // frame and let the reader act on a Board they can no longer read.
      void commands
        .command("board_show", { board: container })
        .then((answer) => {
          if (current !== verificationGeneration) return;
          const known = answer as BoardView | null | undefined;
          if (
            known === null ||
            known === undefined ||
            typeof known !== "object" ||
            known.board !== container ||
            !canReadBoard(known, account)
          ) {
            setVerifiedBoard(null);
            setVerificationError({ container, message: t("boards.dialog.unavailable") });
            return;
          }
          setVerifiedBoard({ container, board: known });
          setVerificationError(null);
        })
        .catch(() => {
          if (current !== verificationGeneration) return;
          setVerifiedBoard(null);
          setVerificationError({ container, message: t("boards.dialog.unavailable") });
        });
    },
  );

  onCleanup(() => {
    taskGeneration += 1;
    tasksGeneration += 1;
    titlesGeneration += 1;
    archivedTitleGeneration += 1;
    filesGeneration += 1;
    verificationGeneration += 1;
  });

  function focusPanel() {
    queueMicrotask(() => {
      if (panelEl?.isConnected) panelEl.focus({ preventScroll: true });
    });
  }

  function findTaskLink(taskId: string): HTMLButtonElement | null {
    if (panelEl === undefined) return null;
    for (const link of panelEl.querySelectorAll<HTMLButtonElement>(".task-dialog__task-link")) {
      if (link.dataset.taskId === taskId) return link;
    }
    return null;
  }

  function handleThreadReady() {
    const pending = pendingRestore;
    if (pending === null) return;
    if (untrack(() => taskTargetKey(currentTarget())) !== pending.targetKey) return;
    pendingRestore = null;
    if (scrollEl !== undefined) scrollEl.scrollTop = pending.scroll;
    const row = findTaskLink(pending.taskId);
    if (row !== null) row.focus({ preventScroll: true });
    else focusPanel();
  }

  function openRelated(related: TaskView) {
    const source = currentTarget();
    if (related.task === source.task || related.group !== source.container) return;
    setRootFocusMessage(null);
    const leavingKey = taskTargetKey(source);
    const scroll = scrollEl?.scrollTop ?? 0;
    pendingRestore = null;
    setTrail((entries) => {
      const last = entries.at(-1);
      if (last === undefined || taskTargetKey(last.target) !== leavingKey) return entries;
      return [
        ...entries.slice(0, -1),
        { ...last, scroll, focusTask: related.task },
        {
          target: {
            container: source.container,
            kind: resolvedKind() ?? source.kind,
            task: related.task,
            thread: related.thread,
          },
          scroll: 0,
        },
      ];
    });
    setPage(null);
    pageTrigger = null;
    setMenuOpen(false);
    closeEdit();
    setCancelArmed(false);
    setCompleteArmed(false);
    setActionError(null);
    setReadError(null);
    setContainerLost(false);
    setTaskBusy(false);
    focusPanel();
    queueMicrotask(() => {
      if (scrollEl) scrollEl.scrollTop = 0;
      focusPanel();
    });
  }

  function popTrail() {
    const entries = trail();
    if (entries.length <= 1) return;
    const leaving = entries[entries.length - 1];
    const previous = entries[entries.length - 2];
    if (leaving === undefined || previous === undefined) return;
    pendingRestore = {
      targetKey: taskTargetKey(previous.target),
      taskId: leaving.target.task,
      scroll: previous.scroll,
    };
    setTrail(entries.slice(0, -1));
    setPage(null);
    pageTrigger = null;
    setMenuOpen(false);
    closeEdit();
    setCancelArmed(false);
    setCompleteArmed(false);
    setActionError(null);
    setReadError(null);
    setContainerLost(false);
    setTaskBusy(false);
    focusPanel();
  }

  function openPage(pageId: string, trigger?: HTMLElement) {
    if (page() !== null) {
      setPage(pageId);
      return;
    }
    const active = document.activeElement;
    pageTrigger =
      trigger ?? (active instanceof HTMLElement && panelEl?.contains(active) ? active : null);
    setMenuOpen(false);
    setPage(pageId);
  }

  function closePage() {
    if (page() === null) return;
    setPage(null);
    const trigger = pageTrigger;
    pageTrigger = null;
    queueMicrotask(() => {
      if (trigger?.isConnected) trigger.focus({ preventScroll: true });
      else if (panelEl?.isConnected) panelEl.focus({ preventScroll: true });
    });
  }

  function closeMenu(reason: MenuCloseReason) {
    if (reason === "outside" || reason === "select" || reason === "tab") {
      suppressBackdrop = true;
      queueMicrotask(() => {
        suppressBackdrop = false;
      });
    }
    setMenuOpen(false);
  }

  function handleBackdrop(): boolean {
    if (suppressBackdrop) {
      suppressBackdrop = false;
      return false;
    }
    if (page() !== null) {
      closePage();
      return false;
    }
    if (menuOpen()) {
      setMenuOpen(false);
      return false;
    }
    return true;
  }

  function handleEscape(): boolean {
    if (page() !== null) {
      closePage();
      return false;
    }
    if (menuOpen()) {
      setMenuOpen(false);
      return false;
    }
    return true;
  }

  function requestClose() {
    if (page() !== null) {
      closePage();
      return;
    }
    if (menuOpen()) {
      setMenuOpen(false);
      return;
    }
    props.onClose();
  }

  function closeControl() {
    if (suppressCloseClick) {
      suppressCloseClick = false;
      if (menuOpen()) setMenuOpen(false);
      return;
    }
    if (page() !== null) {
      closePage();
      return;
    }
    if (menuOpen()) {
      setMenuOpen(false);
      return;
    }
    props.onClose();
  }

  function handleBack(): boolean {
    if (menuOpen()) {
      setMenuOpen(false);
      return true;
    }
    if (page() !== null) {
      closePage();
      return true;
    }
    if (editing()) {
      closeEdit();
      return true;
    }
    if (trail().length > 1) {
      popTrail();
      return true;
    }
    return false;
  }

  createEffect(
    () => props.onRegisterBack,
    (register) => {
      if (register) register(handleBack);
    },
  );

  // A press on the close control while the More menu is open closes only the
  // menu. The listener sits at the capture phase before the menu's own
  // outside-press dismiss, so the following click can tell which press it was.
  onSettled(() => {
    const onPointerDown = (event: PointerEvent) => {
      const target = event.target;
      if (
        menuOpen() &&
        target instanceof Element &&
        target.closest(".task-dialog__close") !== null
      ) {
        suppressCloseClick = true;
        return;
      }
      suppressCloseClick = false;
    };
    document.addEventListener("pointerdown", onPointerDown, true);
    return () => document.removeEventListener("pointerdown", onPointerDown, true);
  });

  function transactionError(reason: unknown): string {
    return kind() === "board" ? boardCommandError(reason) : messageFor(reason);
  }

  function refreshAfterAction(target: TaskTarget) {
    setThreadRefresh((value) => value + 1);
    setRefreshTick((value) => value + 1);
    props.onTaskChanged?.(target);
  }

  async function stopRun(): Promise<void> {
    const current = shownTask();
    if (
      current === null ||
      current.active_run === null ||
      taskBusy() ||
      permissions()?.canStop !== true
    ) {
      return;
    }
    const target = resolvedTarget();
    const key = taskTargetKey(currentTarget());
    const run = current.active_run;
    setTaskBusy(true);
    setActionError(null);
    try {
      await props.commands.command("run_stop", { run });
      if (taskTargetKey(currentTarget()) !== key) return;
      refreshAfterAction(target);
    } catch (reason) {
      if (taskTargetKey(currentTarget()) === key) setActionError(transactionError(reason));
    } finally {
      setTaskBusy(false);
    }
  }

  async function cancelTask(): Promise<void> {
    const current = shownTask();
    if (current === null || taskBusy() || permissions()?.canCancel !== true) return;
    const target = resolvedTarget();
    const key = taskTargetKey(currentTarget());
    setTaskBusy(true);
    setActionError(null);
    try {
      await props.commands.command("task_cancel", { task: current.task });
      if (taskTargetKey(currentTarget()) !== key) return;
      setCancelArmed(false);
      setCompleteArmed(false);
      refreshAfterAction(target);
    } catch (reason) {
      if (taskTargetKey(currentTarget()) === key) setActionError(transactionError(reason));
    } finally {
      setTaskBusy(false);
    }
  }

  async function completeTask(): Promise<void> {
    const current = shownTask();
    if (current === null || taskBusy() || permissions()?.canComplete !== true) return;
    const target = resolvedTarget();
    const key = taskTargetKey(currentTarget());
    setTaskBusy(true);
    setActionError(null);
    try {
      await props.commands.command("task_complete", { task: current.task });
      if (taskTargetKey(currentTarget()) !== key) return;
      setCompleteArmed(false);
      refreshAfterAction(target);
    } catch (reason) {
      if (taskTargetKey(currentTarget()) === key) setActionError(transactionError(reason));
    } finally {
      setTaskBusy(false);
    }
  }

  function requestComplete(): void {
    const current = shownTask();
    if (
      current === null ||
      taskBusy() ||
      permissions()?.canComplete !== true ||
      current.state === "completed" ||
      current.state === "canceled"
    ) {
      return;
    }
    if (current.active_run === null) {
      void completeTask();
      return;
    }
    setCancelArmed(false);
    setCompleteArmed(true);
  }

  async function reopenTask(): Promise<void> {
    const current = shownTask();
    if (
      current === null ||
      taskBusy() ||
      permissions()?.canReopen !== true ||
      (current.state !== "failed" && current.state !== "completed")
    ) {
      return;
    }
    const target = resolvedTarget();
    const key = taskTargetKey(currentTarget());
    setTaskBusy(true);
    setActionError(null);
    try {
      if (current.state === "failed") {
        await props.commands.command("task_reopen", { task: current.task });
      } else {
        await props.commands.command("task_set_state", {
          task: current.task,
          state: "in_progress",
        });
      }
      if (taskTargetKey(currentTarget()) !== key) return;
      refreshAfterAction(target);
    } catch (reason) {
      if (taskTargetKey(currentTarget()) === key) setActionError(transactionError(reason));
    } finally {
      setTaskBusy(false);
    }
  }

  async function archiveTask(archived: boolean): Promise<void> {
    const current = shownTask();
    if (current === null || taskBusy()) return;
    const allowed = archived
      ? permissions()?.canArchive === true
      : permissions()?.canUnarchive === true;
    if (!allowed) return;
    const target = resolvedTarget();
    const key = taskTargetKey(currentTarget());
    setTaskBusy(true);
    setActionError(null);
    try {
      await props.commands.command("task_archive", {
        task: current.task,
        archived,
      });
      if (taskTargetKey(currentTarget()) !== key) return;
      refreshAfterAction(target);
    } catch (reason) {
      if (taskTargetKey(currentTarget()) === key) setActionError(transactionError(reason));
    } finally {
      setTaskBusy(false);
    }
  }

  function handleThreadChanged() {
    setRefreshTick((value) => value + 1);
    props.onTaskChanged?.(resolvedTarget());
  }

  function onFormSaved() {
    closeEdit();
    refreshAfterAction(resolvedTarget());
  }

  const draftKey = () => taskDraftKey(props.account.id, currentTarget());
  const draftValue = () => {
    draftVersion();
    return drafts.get(draftKey()) ?? "";
  };
  const sending = () => sendingKeys()[draftKey()] === true;
  const sendError = () => sendErrors()[draftKey()] ?? null;

  function writeDraft(value: string) {
    const key = draftKey();
    drafts.set(key, value);
    setDraftVersion((version) => version + 1);
    if (sendErrors()[key] !== undefined) {
      const next = { ...sendErrors() };
      delete next[key];
      setSendErrors(next);
    }
  }

  // A phone Task reply follows the shared Chat composer: the draft takes its
  // own row above the controls only when it wraps or holds a line break.
  const replyMultiline = useComposerFit({
    draft: draftValue,
    form: fitForm,
    input: fitInput,
    scope: () => "chat",
    measuringClass: "task-dialog__composer--measuring",
  });

  // Dictation in the Task reply: the same controller as the Chat composer,
  // inserting at the reply caret and keeping a polished take's raw text one
  // undo away.
  let replyTouched = false;
  let pendingSelection: { start: number; end: number } | undefined;
  const [restore, setRestore] = createSignal<TaskDictationRestore | null>(null);
  const voiceSupported = () => {
    const commands = props.commands;
    if (commands && typeof commands.connectionRevision === "function") {
      commands.connectionRevision();
    }
    return typeof commands?.supportsVoiceInput === "function" && commands.supportsVoiceInput();
  };

  function insertDictated(text: string, info: { rawText: string; polished: boolean }) {
    const selection = pendingSelection;
    pendingSelection = undefined;
    const current = drafts.get(draftKey()) ?? "";
    const key = draftKey();
    const insertion = insertDictationText(current, text, selection?.start, selection?.end);
    writeDraft(insertion.value);
    if (info.polished && info.rawText !== text) {
      setRestore({
        key,
        start: insertion.start,
        end: insertion.start + text.length,
        inserted: text,
        rawText: info.rawText,
        value: insertion.value,
      });
    } else {
      setRestore(null);
    }
    queueMicrotask(() => {
      if (!replyInput) return;
      replyInput.focus();
      replyInput.setSelectionRange(insertion.caret, insertion.caret);
    });
  }

  function restoreDictation(): boolean {
    const info = restore();
    if (info === null) return false;
    setRestore(null);
    if (info.key !== draftKey()) return false;
    const restored = applyDictationRestore(drafts.get(info.key) ?? "", info);
    if (restored === null) return false;
    writeDraft(restored.value);
    queueMicrotask(() => {
      if (!replyInput) return;
      replyInput.focus();
      replyInput.setSelectionRange(restored.caret, restored.caret);
    });
    return true;
  }

  const dictation = createDictation({
    voiceSupported,
    polishEnabled: () => dictationPolishEnabled(),
    onInsert: insertDictated,
  });
  const dictating = () => {
    const current = dictation.phase();
    return current === "starting" || current === "recording" || current === "transcribing";
  };
  const dictationNotice = () => {
    const current = dictation.failure();
    return current !== null && dictation.phase() !== "failed" ? current : null;
  };
  const dictationFailure = () => {
    const current = dictation.failure();
    return current !== null && dictation.phase() === "failed" ? current : null;
  };
  const replyCanDictate = () =>
    permissions()?.canPost === true && !sending() && shownTask() !== null;
  const micDisabled = () => !voiceSupported() || !replyCanDictate();

  function beginDictation() {
    if (micDisabled()) return;
    pendingSelection =
      replyTouched && replyInput
        ? { start: replyInput.selectionStart, end: replyInput.selectionEnd }
        : undefined;
    setRestore(null);
    void dictation.toggle();
  }

  function onReplyKeyDown(event: KeyboardEvent & { currentTarget: HTMLTextAreaElement }) {
    if (event.isComposing || event.keyCode === 229) return;
    const mod = event.metaKey || event.ctrlKey;
    if (mod && !event.shiftKey && !event.altKey) {
      const key = event.key.toLowerCase();
      if (key === "z" && restore() !== null) {
        if (restoreDictation()) {
          event.preventDefault();
          return;
        }
      }
      if (key === "d" && draftValue() === "" && !micDisabled()) {
        const current = dictation.phase();
        if (current === "idle" || current === "failed") {
          event.preventDefault();
          beginDictation();
        }
      }
    }
  }

  createEffect(
    () => {
      const info = restore();
      return info === null ? null : ([info, draftKey(), draftValue()] as const);
    },
    (current) => {
      if (current === null) return;
      const [info, key, value] = current;
      if (info.key !== key || value !== info.value) setRestore(null);
    },
  );
  let currentDraftKey: string | undefined;
  createEffect(
    () => draftKey(),
    (next) => {
      if (currentDraftKey === undefined) {
        currentDraftKey = next;
        return;
      }
      if (next === currentDraftKey) return;
      currentDraftKey = next;
      untrack(() => {
        pendingSelection = undefined;
        setRestore(null);
        void dictation.cancel();
      });
    },
  );
  const onDictationHidden = () => {
    void dictation.cancel();
  };
  const onDictationVisibility = () => {
    if (document.hidden) onDictationHidden();
  };
  document.addEventListener("visibilitychange", onDictationVisibility);
  window.addEventListener("neha:window-hidden", onDictationHidden);
  onCleanup(() => {
    document.removeEventListener("visibilitychange", onDictationVisibility);
    window.removeEventListener("neha:window-hidden", onDictationHidden);
    dictation.dispose();
  });

  function usePrompt(text: string) {
    if (permissions()?.canPost !== true || sending()) return;
    const current = drafts.get(draftKey()) ?? "";
    const next = current.trim() === "" ? text : `${current.trimEnd()}\n${text}`;
    writeDraft(next);
    replyInput?.focus();
    queueMicrotask(() => {
      if (!replyInput) return;
      const end = next.length;
      replyInput.setSelectionRange(end, end);
    });
  }

  const promptAction = () =>
    permissions()?.canPost === true && !sending() ? usePrompt : undefined;

  async function submitDraft(event: SubmitEvent): Promise<void> {
    event.preventDefault();
    if (dictating()) return;
    const key = draftKey();
    const raw = drafts.get(key) ?? "";
    setRestore(null);
    if (dictation.failure() !== null) dictation.dismiss();
    if (sendErrors()[key] !== undefined) {
      const next = { ...sendErrors() };
      delete next[key];
      setSendErrors(next);
    }
    try {
      // A receipt must not clear edits made while the reply was in flight.
      if ((await sendReply(raw.trim())) === "sent" && drafts.get(key) === raw) {
        drafts.delete(key);
        setDraftVersion((version) => version + 1);
      }
    } catch (reason) {
      setSendErrors((errors) => ({ ...errors, [key]: messageFor(reason) }));
    }
  }

  // Confirmed Card replies share the Task's send lock and target, not its draft.
  async function sendReply(text: string, mentions?: string[]): Promise<SendOutcome> {
    if (!text || sending() || permissions()?.canPost !== true || !shownTask()) return "failed";
    const target = resolvedTarget();
    const key = draftKey();
    setSendingKeys((keys) => ({ ...keys, [key]: true }));
    try {
      await props.commands.command("message_send", {
        chat: target.container,
        text,
        reply_to: target.thread,
        locale: locale(),
        ...(mentions !== undefined && mentions.length > 0 ? { mentions } : {}),
      });
      if (draftKey() === key) {
        setThreadRefresh((value) => value + 1);
        setRefreshTick((value) => value + 1);
      }
      props.onTaskChanged?.(target);
      return "sent";
    } finally {
      setSendingKeys((keys) => {
        if (keys[key] !== true) return keys;
        const next = { ...keys };
        delete next[key];
        return next;
      });
    }
  }

  async function continueTask(): Promise<void> {
    const current = shownTask();
    const target = taskContinueTarget();
    if (
      current === null ||
      target === null ||
      permissions()?.canPost !== true ||
      sending() ||
      dictating()
    ) {
      return;
    }
    const key = draftKey();
    setRestore(null);
    if (dictation.failure() !== null) dictation.dismiss();
    if (sendErrors()[key] !== undefined) {
      const next = { ...sendErrors() };
      delete next[key];
      setSendErrors(next);
    }
    try {
      await sendReply(`@${target.name} ${t("chat.activity.continuePrompt")}`, [target.id]);
    } catch (reason) {
      setSendErrors((errors) => ({ ...errors, [key]: messageFor(reason) }));
    }
  }

  const backLabel = () => {
    const entries = trail();
    if (entries.length < 2) return t("boards.dialog.back");
    if (blockingError() !== null) return t("boards.dialog.back");
    const previousTarget = entries[entries.length - 2]?.target;
    if (previousTarget === undefined) return t("boards.dialog.back");
    const previous = titleForTarget(previousTarget);
    return previous === ""
      ? t("boards.dialog.back")
      : t("boards.dialog.backTo", { title: previous });
  };

  async function setTaskState(): Promise<void> {
    const current = shownTask();
    if (current === null || taskBusy() || permissions()?.canSetState !== true) return;
    if (current.state !== "draft" && current.state !== "paused") return;
    const plan =
      resolvedKind() === "group"
        ? planPlainGroupReady(group(), current, props.bots)
        : ({ kind: "ready" } as const);
    if (plan.kind === "no_assignee") {
      setActionError(t("task.create.noAssignee"));
      return;
    }
    if (plan.kind === "pick_assignee") {
      setActionError(null);
      setEditThenSetReady(true);
      setEditing(true);
      return;
    }
    const target = resolvedTarget();
    const key = taskTargetKey(currentTarget());
    let updatedAssignee = false;
    setTaskBusy(true);
    setActionError(null);
    try {
      if (plan.kind === "assign_sole") {
        await props.commands.command("task_update", {
          task: current.task,
          assignee: plan.botId,
        });
        updatedAssignee = true;
      }
      // Re-check identity and authority before the state write; a partial
      // assignment still refreshes the surface.
      const latest = shownTask();
      if (
        latest === null ||
        latest.task !== current.task ||
        permissions()?.canSetState !== true ||
        (latest.state !== "draft" && latest.state !== "paused")
      ) {
        if (updatedAssignee && taskTargetKey(currentTarget()) === key) {
          refreshAfterAction(target);
        }
        return;
      }
      await props.commands.command("task_set_state", { task: current.task, state: "ready" });
      if (taskTargetKey(currentTarget()) !== key) return;
      refreshAfterAction(target);
    } catch (reason) {
      if (updatedAssignee && taskTargetKey(currentTarget()) === key) {
        refreshAfterAction(target);
      }
      if (taskTargetKey(currentTarget()) === key) setActionError(messageFor(reason));
    } finally {
      setTaskBusy(false);
    }
  }

  function menuGroups(): TaskMenuGroups {
    const current = shownTask();
    const policy = permissions();
    if (current === null || policy === null) {
      return { primary: [], secondary: ["open"], danger: [] };
    }
    return taskMenuGroups({
      permissions: policy,
      state: current.state,
      canOpen: true,
      canEdit: true,
      hasSource: false,
      canReadHistory: false,
      hasCoding: false,
    });
  }

  function menuItem(id: TaskMenuActionId) {
    const current = () => shownTask();
    switch (id) {
      case "copyLink": {
        return (
          <MenuItem
            label={t("page.link.copy")}
            icon="link"
            data-task-action="copy-link"
            data-task-menu-action="copy-link"
            onSelect={() => {
              const task = shownTask();
              if (task !== null) {
                copyLinkFeedback.copy(
                  buildThreadLink(containerId(), task.thread, spaceExternalOrigin()),
                );
              }
            }}
          />
        );
      }
      case "open":
        return (
          <MenuItem
            label={
              kind() === "board"
                ? t("boards.dialog.viewInBoard")
                : t("boards.dialog.openGroupThread")
            }
            icon={kind() === "board" ? "kanban" : "users"}
            data-task-action="open-source"
            onSelect={() => props.onOpenSource(resolvedTarget())}
          />
        );
      case "complete":
        return (
          <MenuItem
            label={t("task.complete")}
            icon="check"
            disabled={taskBusy()}
            data-task-action="complete"
            data-task-menu-action="complete"
            onSelect={requestComplete}
          />
        );
      case "set-ready":
        return (
          <MenuItem
            label={t("task.setState.toReady")}
            icon="play"
            disabled={taskBusy()}
            data-task-action="set-ready"
            onSelect={() => void setTaskState()}
          />
        );
      case "retry":
      case "reopen":
        return (
          <MenuItem
            label={current()?.state === "failed" ? t("task.retry") : t("task.reopen")}
            icon="repeat"
            disabled={taskBusy()}
            data-task-action={current()?.state === "failed" ? "retry" : "reopen"}
            onSelect={() => void reopenTask()}
          />
        );
      case "stop":
        return (
          <MenuItem
            label={t("chat.stop")}
            icon="stop"
            disabled={taskBusy()}
            data-task-action="stop"
            onSelect={() => void stopRun()}
          />
        );
      case "edit":
        return (
          <MenuItem
            label={t("task.edit")}
            icon="edit"
            disabled={taskBusy()}
            data-task-action="edit"
            onSelect={() => {
              setEditThenSetReady(false);
              setEditing(true);
            }}
          />
        );
      case "cancel":
        return (
          <MenuItem
            label={t("task.cancel")}
            icon="trash"
            danger
            disabled={taskBusy()}
            data-task-action="cancel"
            onSelect={() => {
              setCompleteArmed(false);
              setCancelArmed(true);
            }}
          />
        );
      case "archive":
        return (
          <MenuItem
            label={t("boards.task.archive")}
            icon="folder"
            disabled={taskBusy()}
            data-task-action="archive"
            data-task-menu-action="archive"
            onSelect={() => void archiveTask(true)}
          />
        );
      case "unarchive":
        return (
          <MenuItem
            label={t("boards.task.unarchive")}
            icon="repeat"
            disabled={taskBusy()}
            data-task-action="unarchive"
            data-task-menu-action="unarchive"
            onSelect={() => void archiveTask(false)}
          />
        );
      case "source":
      case "history":
      case "coding":
        return null;
      default: {
        const exhaustive: never = id;
        return exhaustive;
      }
    }
  }

  const canCompose = () =>
    shownTask() !== null && permissions() !== null && blockingError() === null;

  const moreLabel = () =>
    t("boards.more", {
      name: blockingError() !== null ? t("boards.dialog.unavailableTitle") : heroTitle(),
    });

  const outsideFilter = () => {
    if (blockingError() !== null || shownTask() === null) return false;
    return props.outsideFilter?.(currentTarget().task) === true;
  };

  function retryBlocking() {
    setRetryNonce((value) => value + 1);
  }

  function retryTasks() {
    setTasksError(null);
    setRefreshTick((value) => value + 1);
  }

  const byline = () => (
    <Show when={shownTask()}>
      {(current) => (
        <div class="task-dialog__byline" data-task-byline>
          <span class="task-dialog__who">
            <Show when={botIdentity()}>
              {(bot) => (
                <Show when={bot().known}>
                  <BotAvatar
                    name={bot().name}
                    picture={bot().picture}
                    state="idle"
                    size="sm"
                    showDot={false}
                  />
                </Show>
              )}
            </Show>
            <span class="task-dialog__bot">{botIdentity()?.name ?? t("task.unassigned")}</span>
          </span>
          <Show
            when={isActiveTaskState(current().state)}
            fallback={
              <StatePill
                state={taskPillState(current().state)}
                label={t(taskStateLabelKey(current().state))}
              />
            }
          >
            <Show when={taskLiveWord()}>
              {(word) => (
                <span
                  class={`task-dialog__live${
                    word().tone === "danger" ? " task-dialog__live--danger" : ""
                  }`}
                  data-task-live={word().tone}
                >
                  <Show when={word().icon}>{(icon) => <Icon name={icon()} size="sm" />}</Show>
                  <span>{word().label}</span>
                </span>
              )}
            </Show>
            <Show when={taskLiveWord() === null && taskRecovery() === null}>
              <StatePill
                state={taskPillState(current().state)}
                label={t(taskStateLabelKey(current().state))}
              />
            </Show>
          </Show>
          <For each={current().tags}>{(tag) => <Badge class="task-dialog__tag">{tag}</Badge>}</For>
          <Show when={!props.soloLocal}>
            <span class="task-dialog__meta">
              {t("boards.threadOwner", { name: userName(current().owner) })}
            </span>
          </Show>
          <BackgroundProcessesPill
            commands={props.commands}
            chat={containerId()}
            thread={current().thread}
            onStopped={() => setRefreshTick((value) => value + 1)}
          />
          <TaskStateHistory
            class="task-dialog__history"
            history={current().state_history}
            current={current()}
            bots={props.bots}
            users={props.users}
            deletedBots={deletedBots()}
            accountId={props.account.id}
            hideWhenEmpty
          />
        </div>
      )}
    </Show>
  );

  return (
    <DialogShell
      size="lg"
      class="task-dialog"
      layerClass="task-dialog-layer"
      data-task={currentTarget().task}
      data-source-kind={kind()}
      rawBody
      hideClose
      closeLabel={t("boards.dialog.close")}
      headerContent={() => null}
      labelledBy={titleId}
      inertSiblings
      initialFocus={() => panelEl}
      panelRef={(element) => {
        panelEl = element;
      }}
      onClose={requestClose}
      onEscape={handleEscape}
      onBackdrop={handleBackdrop}
      headerStart={
        <div class="task-dialog__head-start">
          <Show when={trail().length > 1}>
            <IconButton
              icon="chevron-left"
              shape="circle"
              variant="quiet"
              class="task-dialog__back"
              label={backLabel()}
              onClick={popTrail}
            />
          </Show>
          <div class="task-dialog__source" data-source-kind={kind()}>
            <Icon name={kind() === "board" ? "kanban" : "users"} size="sm" />
            <Show when={blockingError() === null && containerName() !== ""}>
              <span class="task-dialog__source-name">{containerName()}</span>
            </Show>
          </div>
        </div>
      }
      headerActions={
        <div class="task-dialog__head-actions">
          <IconButton
            ref={(element) => {
              moreTrigger = element;
            }}
            icon="more"
            shape="circle"
            variant="quiet"
            class="task-dialog__more"
            label={moreLabel()}
            ariaHasPopup="menu"
            ariaExpanded={menuOpen()}
            ariaControls={menuOpen() ? menuId : undefined}
            onClick={() => setMenuOpen((open) => !open)}
          />
          <MenuPanel
            anchor={moreTrigger}
            open={menuOpen()}
            label={moreLabel()}
            align="end"
            minWidth={176}
            maxWidth={280}
            class="task-dialog__menu"
            panelRef={(element) => {
              element.id = menuId;
            }}
            onClose={closeMenu}
          >
            <For each={menuGroups().primary}>{(id) => menuItem(id)}</For>
            <Show
              when={
                menuGroups().primary.length > 0 &&
                (menuGroups().secondary.length > 0 || menuGroups().danger.length > 0)
              }
            >
              <MenuSeparator />
            </Show>
            <For each={menuGroups().secondary}>{(id) => menuItem(id)}</For>
            <Show when={menuGroups().secondary.length > 0 && menuGroups().danger.length > 0}>
              <MenuSeparator />
            </Show>
            <For each={menuGroups().danger}>{(id) => menuItem(id)}</For>
          </MenuPanel>
          <IconButton
            icon="x"
            shape="circle"
            variant="quiet"
            class="task-dialog__close"
            label={t("boards.dialog.close")}
            onClick={closeControl}
          />
        </div>
      }
    >
      <CopyLinkFeedback
        controller={copyLinkFeedback}
        copiedLabel={t("page.link.copied")}
        class="task-dialog__copy-feedback"
      />
      <div class="task-dialog__confirm" hidden={!cancelArmed()}>
        <InlineConfirm
          armed={cancelArmed()}
          hiddenTrigger
          label={t("task.cancel")}
          confirmLabel={t("task.cancel")}
          hint={t("task.cancel.confirmHint")}
          disabled={taskBusy()}
          fallback={() => moreTrigger}
          onArm={() => setCancelArmed(true)}
          onCancel={() => setCancelArmed(false)}
          onConfirm={cancelTask}
        />
      </div>
      <div class="task-dialog__confirm" hidden={!completeArmed()}>
        <InlineConfirm
          armed={completeArmed()}
          hiddenTrigger
          tone="neutral"
          label={t("task.complete")}
          confirmLabel={t("task.complete")}
          hint={t("task.complete.confirmHint")}
          disabled={taskBusy()}
          fallback={() => moreTrigger}
          onArm={() => setCompleteArmed(true)}
          onCancel={() => setCompleteArmed(false)}
          onConfirm={completeTask}
        />
      </div>
      <Show when={actionError()}>
        {(said) => (
          <Banner tone="error" class="task-dialog__banner">
            {said()}
          </Banner>
        )}
      </Show>
      <div
        class="task-dialog__scroll"
        ref={(element) => {
          scrollEl = element;
        }}
      >
        <Show
          when={blockingError() === null}
          fallback={
            <div class="task-dialog__error task-dialog__error-state">
              <h1 id={titleId} class="task-dialog__title">
                {t("boards.dialog.unavailableTitle")}
              </h1>
              <p class="task-dialog__error-text">{blockingError()}</p>
              <Button variant="quiet" class="task-dialog__retry" onClick={retryBlocking}>
                {t("boards.retry")}
              </Button>
            </div>
          }
        >
          <div class="task-dialog__hero">
            <h1 id={titleId} class="task-dialog__title">
              {heroTitle()}
            </h1>
            {byline()}
            <Show when={outsideFilter()}>
              <p class="task-dialog__outside-filter" data-outside-filter="true" role="note">
                <Icon name="filter" size="sm" />
                <span>{t("boards.dialog.outsideFilter")}</span>
              </p>
            </Show>
          </div>
          <Show when={shownTask()?.archived_at != null}>
            <Banner
              tone="info"
              role="status"
              class="task-dialog__archived"
              action={
                <Show when={permissions()?.canUnarchive === true}>
                  <Button
                    variant="quiet"
                    size="sm"
                    loading={taskBusy()}
                    disabled={taskBusy()}
                    onClick={() => void archiveTask(false)}
                  >
                    {t("boards.task.unarchive")}
                  </Button>
                </Show>
              }
            >
              {t("thread.archived.banner")}
            </Banner>
          </Show>
          <Show when={taskRecovery()}>
            {(recovery) => (
              <div
                class="task-dialog__recovery"
                data-kind="notice"
                data-task-recovery={recovery().tone}
              >
                <span
                  class={`task-dialog__recovery-status${
                    recovery().tone === "danger" ? " task-dialog__recovery-status--danger" : ""
                  }`}
                >
                  <Icon name={recovery().icon} size="sm" />
                  <span>{recovery().label}</span>
                </span>
                <Show when={permissions()?.canPost === true && taskContinueTarget() !== null}>
                  <Button
                    variant={recovery().actionTone}
                    size="sm"
                    class="task-dialog__recovery-action"
                    disabled={sending() || dictating()}
                    onClick={() => void continueTask()}
                  >
                    <span>{t("chat.activity.continue")}</span>
                  </Button>
                </Show>
                <Show
                  when={
                    shownTask()?.state === "paused" &&
                    taskContinueTarget() === null &&
                    permissions()?.canSetState === true
                  }
                >
                  <Button
                    variant={recovery().actionTone}
                    size="sm"
                    class="task-dialog__recovery-action"
                    disabled={taskBusy()}
                    onClick={() => void setTaskState()}
                  >
                    <span>{t("task.setState.toReady")}</span>
                  </Button>
                </Show>
              </div>
            )}
          </Show>
          <Show when={workPlanVisible()}>
            {(summary) => (
              <Show when={shownTask()}>
                {(current) => (
                  <Show when={current().task} keyed>
                    <WorkProgressList
                      class="task-dialog__progress"
                      summary={summary()}
                      entries={workPlanEntries()}
                      state={workPlanState()}
                      archive={
                        current().archived_at != null ||
                        containerArchived() ||
                        isTerminalTaskState(current().state)
                      }
                      embedded
                      showHeading
                      why={workPlanWhy()}
                      now={now()}
                      entriesFailed={progressFailed()}
                      onRetryEntries={retryProgress}
                    />
                  </Show>
                )}
              </Show>
            )}
          </Show>
          <Show
            when={shownTask()}
            fallback={
              <div class="task-dialog__loading">
                <LoadingState label={t("common.loading")} />
              </div>
            }
          >
            {(current) => (
              <Show when={currentTarget()} keyed>
                {(target) => (
                  <TaskThread
                    kind={kind()}
                    containerId={target.container}
                    task={current()}
                    threadCache={props.threadCache}
                    account={props.account}
                    users={props.users}
                    bots={props.bots}
                    computers={props.computers}
                    deletedBots={deletedBots()}
                    files={files()}
                    credentials={props.credentials}
                    vaultEntries={props.vaultEntries}
                    approvalDecisions={props.approvalDecisions}
                    commands={props.commands}
                    events={props.events}
                    pageEvents={props.pageEvents}
                    peopleEvents={props.peopleEvents}
                    soloLocal={props.soloLocal}
                    soloOwner={permissions()?.soloOwner ?? false}
                    archived={containerArchived()}
                    canPost={permissions()?.canPost ?? false}
                    tasks={tasks()}
                    titles={mergedTitles()}
                    tasksError={tasksError()}
                    onRetryTasks={retryTasks}
                    refreshKey={threadRefresh()}
                    onVaultChanged={props.onVaultChanged}
                    onOpenBotChat={props.onOpenBotChat}
                    onOpenBotComputerSettings={props.onOpenBotComputerSettings}
                    onOpenComputers={props.onOpenComputers}
                    onOpenApprovalsSettings={props.onOpenApprovalsSettings}
                    onOpenAction={props.onOpenAction}
                    onOpenAllTasks={props.onOpenAllTasks}
                    onOpenGroupBoard={props.onOpenGroupBoard}
                    focusWait={props.focusWait}
                    liveActivity={taskLive()?.activity}
                    onOpenTaskRef={props.onOpenTaskRef}
                    workPlanOf={(group, thread, task) => {
                      const store = props.workPlans;
                      if (store?.hasSurface(group, thread)) {
                        return store.summaryOf(group, thread);
                      }
                      const known = task
                        ? tasks().find((entry) => entry.task === task)
                        : tasks().find(
                            (entry) => entry.thread === thread || entry.root_message === thread,
                          );
                      if (known?.work_plan_summary) return known.work_plan_summary;
                      const summary = Object.values(threadSummaries()).find(
                        (entry) => entry.thread.id === thread,
                      );
                      if (summary?.work_plan) return workPlanSummaryFromPlan(summary.work_plan);
                      return summary?.thread.work_plan_summary ?? null;
                    }}
                    groups={props.groups}
                    boards={props.boards}
                    onOpenPage={openPage}
                    onOpenTask={openRelated}
                    onUsePrompt={promptAction()}
                    onSend={!sending() && !dictating() ? sendReply : undefined}
                    scrollContainer={() => scrollEl}
                    onChanged={handleThreadChanged}
                    onReady={handleThreadReady}
                    nextRequest={props.nextRequest}
                    readSeqs={props.readSeqs}
                    readBaselineSeq={props.readBaselineSeq}
                    unreadThreads={props.unreadThreads?.[target.container]}
                    onMarkThreadRead={props.onMarkThreadRead}
                    focusMessage={trail().length === 1 ? rootFocusMessage() : null}
                    onFocusMessageConsumed={(message) => {
                      if (rootFocusMessage() === message) setRootFocusMessage(null);
                    }}
                  />
                )}
              </Show>
            )}
          </Show>
        </Show>
      </div>
      <Show when={task()}>
        {(current) => (
          <Show when={!containerArchived() && current().archived_at == null}>
            <DeferredWakeBar
              chatId={current().group}
              threadId={current().thread}
              commands={props.commands}
            />
          </Show>
        )}
      </Show>
      <Show when={canCompose()}>
        <Show
          when={permissions()?.canPost === true}
          fallback={
            <footer class="task-dialog__readonly">
              <Icon name="lock" size="sm" />
              <span>
                {containerArchived() ? t("boards.threadArchived") : t("boards.threadReadOnly")}
              </span>
            </footer>
          }
        >
          <form
            ref={(element) => setFitForm(element)}
            class={`task-dialog__composer${
              replyMultiline() && !dictating() ? " task-dialog__composer--multiline" : ""
            }`}
            onSubmit={(event) => void submitDraft(event)}
            onKeyDown={(event) => {
              if (event.key === "Escape" && dictating()) {
                event.preventDefault();
                void dictation.cancel();
              }
            }}
          >
            <Show when={sendError()}>
              {(said) => (
                <Banner tone="error" class="task-dialog__send-error">
                  {said()}
                </Banner>
              )}
            </Show>
            <Show when={dictationNotice() !== null || restore() !== null}>
              <div class="task-dialog__dictation-status" role="status">
                <Show when={dictationNotice()}>
                  {(item) => (
                    <>
                      <p class="task-dialog__dictation-line">
                        {t(dictationNoticeMessageKey(item()))}
                      </p>
                      <Show when={item().kind === "no-model" && props.onOpenModelsSettings}>
                        <Button
                          variant="link"
                          size="sm"
                          class="task-dialog__dictation-link"
                          onClick={() => props.onOpenModelsSettings?.()}
                        >
                          {t("chatActions.dictation.openModels")}
                        </Button>
                      </Show>
                    </>
                  )}
                </Show>
                <Show when={restore() !== null}>
                  <p class="task-dialog__dictation-line">{t("chatActions.dictation.polished")}</p>
                  <Button
                    variant="link"
                    size="sm"
                    class="task-dialog__dictation-link"
                    onClick={() => restoreDictation()}
                  >
                    {t("chatActions.dictation.restore")}
                  </Button>
                </Show>
              </div>
            </Show>
            <Show when={dictationFailure()}>
              {(item) => (
                <div class="task-dialog__dictation-failure">
                  <p class="task-dialog__dictation-line" role="alert">
                    <Icon name="alert" size="sm" />
                    <span>{t(dictationFailureMessageKey(item()))}</span>
                  </p>
                  <Show when={dictation.retryPending()}>
                    <Button
                      variant="ghost"
                      size="sm"
                      class="task-dialog__dictation-retry"
                      disabled={dictation.phase() === "transcribing"}
                      onClick={() => void dictation.retry()}
                    >
                      {t("chatActions.dictation.retry")}
                    </Button>
                  </Show>
                </div>
              )}
            </Show>
            <div class="task-dialog__type">
              <Show
                when={!dictating()}
                fallback={
                  <div class="task-dialog__dictation">
                    <IconButton
                      class="task-dialog__dictation-cancel"
                      icon="x"
                      size="md"
                      shape="circle"
                      label={t("chatActions.dictation.cancel")}
                      onClick={() => void dictation.cancel()}
                    />
                    <div class="task-dialog__dictation-body">
                      <Show
                        when={dictation.phase() === "transcribing"}
                        fallback={
                          <>
                            <span class="task-dialog__dictation-level" aria-hidden="true">
                              <For each={DICTATION_WAVE_BAR_FACTORS}>
                                {(factor) => (
                                  <span
                                    class="task-dialog__dictation-bar"
                                    style={{
                                      height: dictationBarHeight(dictation.level(), factor),
                                    }}
                                  />
                                )}
                              </For>
                            </span>
                            <Show when={dictation.phase() === "starting"}>
                              <span class="task-dialog__dictation-text" role="status">
                                {t("chatActions.dictation.preparing")}
                              </span>
                            </Show>
                            <span class="task-dialog__dictation-time">
                              {formatDictationTime(dictation.elapsedMs())}
                            </span>
                          </>
                        }
                      >
                        <span class="task-dialog__dictation-text" role="status">
                          {t("chatActions.dictation.transcribing")}
                        </span>
                      </Show>
                    </div>
                    <Show when={dictation.phase() === "recording"}>
                      <IconButton
                        class="task-dialog__dictation-done"
                        icon="check"
                        size="md"
                        shape="circle"
                        variant="primary"
                        label={t("chatActions.dictation.done")}
                        onClick={() => void dictation.stop()}
                      />
                    </Show>
                  </div>
                }
              >
                <textarea
                  ref={(element) => {
                    replyInput = element;
                    setFitInput(element);
                  }}
                  class="task-dialog__input"
                  name="task_reply"
                  rows={1}
                  maxlength={800}
                  value={draftValue()}
                  placeholder={
                    kind() === "group" ? t("group.threads.reply") : t("boards.threadPlaceholder")
                  }
                  aria-label={t("boards.threadReply")}
                  disabled={sending()}
                  onFocus={() => {
                    replyTouched = true;
                  }}
                  onInput={(event) => {
                    replyTouched = true;
                    setRestore(null);
                    writeDraft(event.currentTarget.value);
                  }}
                  onKeyDown={onReplyKeyDown}
                />
                <Show when={voiceSupported()}>
                  <IconButton
                    class="task-dialog__mic"
                    icon="mic"
                    size="md"
                    shape="circle"
                    label={t("chatActions.dictation.start")}
                    disabled={micDisabled()}
                    onClick={beginDictation}
                  />
                </Show>
                <IconButton
                  class="task-dialog__send"
                  type="submit"
                  icon="arrow-up"
                  size="md"
                  shape="circle"
                  variant="primary"
                  label={sending() ? t("boards.threadSending") : t("boards.threadSend")}
                  disabled={
                    !(permissions()?.canPost === true) || sending() || draftValue().trim() === ""
                  }
                />
              </Show>
            </div>
          </form>
        </Show>
      </Show>
      <Show when={page()}>
        {(pageId) => (
          <div class="task-dialog__page">
            <Loading fallback={null}>
              <PageViewer
                page={pageId()}
                commands={props.commands}
                account={props.account}
                users={props.users}
                groups={props.groups}
                boards={boardsForPages()}
                soloLocal={props.soloLocal}
                publicPagesEnabled={props.publicPagesEnabled}
                pageEvents={props.pageEvents}
                onClose={closePage}
              />
            </Loading>
          </div>
        )}
      </Show>
      <Show when={editing() && shownTask() !== null && containerReady()}>
        <Loading fallback={null}>
          <TaskFormSheet
            mode="edit"
            group={(kind() === "board" ? board() : group()) as BoardView | Group}
            account={props.account}
            thenSetReady={editThenSetReady()}
            onPartialUpdate={() => {
              setRefreshTick((value) => value + 1);
              props.onTaskChanged?.(resolvedTarget());
            }}
            task={shownTask() ?? undefined}
            tasks={tasks()}
            titles={mergedTitles()}
            bots={props.bots}
            commands={props.commands}
            onClose={closeEdit}
            onSaved={onFormSaved}
          />
        </Loading>
      </Show>
    </DialogShell>
  );
}
