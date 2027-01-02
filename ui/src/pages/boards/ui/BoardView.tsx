import {
  createEffect,
  createMemo,
  createSignal,
  createTrackedEffect,
  For,
  Loading,
  onCleanup,
  Show,
  untrack,
} from "solid-js";
import type {
  Account,
  AttentionEntry,
  BoardView as Board,
  Bot,
  Commands,
  Computer,
  FileSummary,
  Group,
  NotificationScope,
  TaskView,
  ThreadSummary,
  UnreadThreadSummary,
  User,
} from "@/shared/api";
import { unpackMessagePage } from "@/shared/api";
import { t } from "@/shared/i18n";
import type { WorkPlanStore } from "@/shared/lib/chat";
import { loadTaskThreadSummaries } from "@/shared/lib/chat";
import { createProcessList, runningProcessCountsByThread } from "@/shared/lib/computers";
import {
  attentionId,
  type BoardFocusRequest,
  boardRequestSummary,
  boardRequestsFor,
  canManageBoard,
  canPostBoard,
  isLiveInfoNotRunning,
  locateBoardRequestTask,
  noTaskFilter,
  resolveTaskLiveInfo,
  type TaskFilter,
  type TaskLiveInfo,
  type TaskOpenOptions,
  type TaskOpenOrigin,
  type TaskPermissions,
  taskBotOwner,
  taskDisplayTitle,
  taskFilterActive,
  taskFilterCount,
  taskMatchesFilter,
  taskPermissions,
  taskRequestEntries,
} from "@/shared/lib/domain";
import { isAccessLost } from "@/shared/lib/errors";
import { dateTimeLabel, plainPreview } from "@/shared/lib/format";
import { createNarrowViewport, createNowTicker } from "@/shared/lib/interaction";
import { createHistoryDialog } from "@/shared/lib/navigation";
import ActionMenu, { type ActionMenuItem } from "@/shared/ui/ActionMenu";
import Badge from "@/shared/ui/Badge";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import DialogShell from "@/shared/ui/DialogShell";
import EmptyState from "@/shared/ui/EmptyState";
import Icon from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import { LoadingState } from "@/shared/ui/Spinner";
import TabBar, { Tab, TabPanel } from "@/shared/ui/TabBar";
import { BackgroundProcessPill } from "@/widgets/background-processes";
import TaskFormSheet from "@/widgets/task-form-sheet";
import { BoardTaskFilter, BoardTaskLanes, focusTaskFilterAfterClear } from "@/widgets/task-lanes";
import type { BoardDetailCache, BoardDetailCacheToken } from "../model/boardDetailCache";
import { boardCommandError } from "../model/errors";
import BoardCanvas from "./BoardCanvas";
import BoardLibrary from "./BoardLibrary";
import BoardScopeMenu from "./BoardScopeMenu";
import BoardSettingsSheet from "./BoardSettingsSheet";
import "./BoardsPage.css";

type BoardTab = "tasks" | "canvas" | "library";

// A Task the reader chose to see in its Board after closing a Task card. The
// Board locates the card once its Tasks are in, or focuses the list when the
// Task is no longer shown.
export interface BoardTaskReveal {
  board: string;
  task: string;
  request: number;
}

interface BoardViewProps {
  boardId: string;
  connectionUncertain?: boolean;
  // Where a Search result lands inside this Board, once.
  focus: BoardFocusRequest | null;
  reveal?: BoardTaskReveal | null;
  onClearBoardReveal?: () => void;
  account: Account;
  // A one-person Local Deployment keeps Board settings and Bots while dropping
  // every human sharing surface; its settings entry says what it opens.
  soloLocal?: boolean;
  // Whether the Space serves public Pages, so a Page viewer may offer an
  // owner a public read-only link.
  publicPagesEnabled?: boolean;
  // Every readable Board, so a Page in Library names its Board.
  boards: Board[];
  // Every readable Group, so a Page in Library can restore Group sharing.
  groups?: Group[];
  users: User[];
  bots: Bot[];
  computers: Computer[];
  // The caller's answerable requests across readable Boards.
  attention?: AttentionEntry[];
  // Unread Task Threads inside this Board, keyed by Thread root id.
  unreadThreads?: Record<string, UnreadThreadSummary>;
  commands: Commands;
  workPlans?: WorkPlanStore;
  // The Boards store's Board detail snapshots; absent in isolated view tests.
  detailCache?: BoardDetailCache;
  // The Boards store's Tasks and whether they answered, used to seed a cold open.
  storeTasks?: () => TaskView[];
  storeTasksLoaded?: () => boolean;
  // Moves when a Board, Task, Canvas, or Message event arrives.
  events: () => number;
  openings: number;
  pageEvents: number;
  notificationMuted: (scope: NotificationScope) => boolean;
  notificationBusy: (scope: NotificationScope) => boolean;
  onNotificationMute: (scope: NotificationScope, muted: boolean) => Promise<boolean>;
  refreshBoards: () => Promise<boolean>;
  onBack: () => void;
  // Moves between All Tasks, an open Board, Chats, and Automations.
  onNavigate: (next: "chats" | "all-tasks" | "automations") => void;
  onOpenBoard: (board: string) => void;
  // Opens one Task's card above the Board; the Board keeps its lanes, filter,
  // and scroll while the card is open.
  onOpenTask: (task: TaskView, options?: TaskOpenOptions, board?: Board) => void;
  // Consumes a Board focus request once this open Board applied it.
  onClearBoardFocus?: () => void;
}

// One standalone Board: its Tasks, Canvas, and Library. The Board is a
// container of its own; a Task's card opens above the lanes, never replacing
// the list or the roster, and an archived Board stays readable with every
// write withheld.
export default function BoardView(props: BoardViewProps) {
  const [board, setBoard] = createSignal<Board | null>(null);
  const [status, setStatus] = createSignal<"loading" | "ready" | "error">("loading");
  const [error, setError] = createSignal<string | null>(null);
  const [tasks, setTasks] = createSignal<TaskView[]>([]);
  const [tasksLoading, setTasksLoading] = createSignal(true);
  const [tasksError, setTasksError] = createSignal<string | null>(null);
  const [titles, setTitles] = createSignal<Record<string, string>>({});
  const [replyCounts, setReplyCounts] = createSignal<Record<string, number>>({});
  const [threadSummaries, setThreadSummaries] = createSignal<Record<string, ThreadSummary>>({});
  const [threadsLoaded, setThreadsLoaded] = createSignal(false);
  createTrackedEffect(() => {
    const store = props.workPlans;
    if (!store) return;
    store.seedTasks([...tasks(), ...archivedTasks()]);
    store.seedThreads(Object.values(threadSummaries()));
  });
  const [files, setFiles] = createSignal<Record<string, FileSummary>>({});
  const [threadHints, setThreadHints] = createSignal<
    Record<string, { file?: string; page?: boolean }>
  >({});
  const [tab, setTab] = createSignal<BoardTab>("tasks");
  const [taskFormOpen, setTaskFormOpen] = createSignal(false);
  // The Task being edited in place from a card's quick menu. The form takes an
  // immutable snapshot, so opening another card always edits that Task.
  const [editingTask, setEditingTask] = createSignal<TaskView | null>(null);
  const [settingsOpen, setSettingsOpen] = createSignal(false);
  const [settingsTab, setSettingsTab] = createSignal<"settings" | "share">("settings");
  const [requestNotice, setRequestNotice] = createSignal<string | null>(null);
  const [infoOpen, setInfoOpen] = createSignal(false);
  // The Task narrowing lives above the lanes so opening a card and coming
  // back keeps it, along with the list position and the card's focus.
  const [taskFilter, setTaskFilter] = createSignal<TaskFilter>(noTaskFilter());
  const [filtersOpen, setFiltersOpen] = createSignal(false);
  const [returnFocus, setReturnFocus] = createSignal<string | null>(null);
  // The File a Search result landed on in Library.
  const [libraryFocus, setLibraryFocus] = createSignal<string | null>(null);
  // The Page a Search result named, which Library opens in the viewer once
  // its rows are in. The request number lets the same Page open again.
  const [libraryPage, setLibraryPage] = createSignal<{
    page: string;
    request: number;
  } | null>(null);
  let appliedFocus = 0;
  let appliedReveal = 0;
  const [archiveArmed, setArchiveArmed] = createSignal(false);
  const [deleteArmed, setDeleteArmed] = createSignal(false);
  const [actionBusy, setActionBusy] = createSignal(false);
  const [actionError, setActionError] = createSignal<string | null>(null);
  const narrow = createNarrowViewport();
  const now = createNowTicker();
  const requestQueue = createHistoryDialog({ isMobile: narrow, key: "BoardRequests" });
  let boardGeneration = 0;
  let taskGeneration = 0;
  let boardToken: BoardDetailCacheToken | undefined;
  let boardFresh = false;
  let tasksFresh = false;
  let currentBoardId = untrack(() => props.boardId);
  let snapshotBoard: Board | null = null;
  let snapshotTasks: TaskView[] = [];
  let snapshotTitles: Record<string, string> = {};
  let snapshotFiles: Record<string, FileSummary> = {};
  let snapshotThreadHints: Record<string, { file?: string; page?: boolean }> = {};
  let snapshotReplyCounts: Record<string, number> = {};
  let snapshotThreadSummaries: Record<string, ThreadSummary> | undefined;
  let archivedTaskGeneration = 0;
  let archivedTitleGeneration = 0;
  const [archivedTasks, setArchivedTasks] = createSignal<TaskView[]>([]);
  const [archivedTasksLoaded, setArchivedTasksLoaded] = createSignal(false);
  const [archivedTasksLoading, setArchivedTasksLoading] = createSignal(false);
  const [archivedTasksError, setArchivedTasksError] = createSignal<string | null>(null);
  const [archivedTitles, setArchivedTitles] = createSignal<Record<string, string>>({});
  let moreTrigger: HTMLButtonElement | undefined;
  let mainPane: HTMLDivElement | undefined;
  const [headerElement, setHeaderElement] = createSignal<HTMLElement>();
  const bodyElement = () => mainPane?.querySelector<HTMLDivElement>(".board-view__body");
  let filterTrigger: HTMLButtonElement | undefined;
  let filterPanel: HTMLDivElement | undefined;
  let returnScroll = 0;
  let returnBoard: string | null = null;

  const processList = createProcessList(props.commands, () => {
    const current = board();
    return current && current.board === props.boardId ? { chat: current.board } : null;
  });
  const runningProcessesByThread = createMemo(() =>
    runningProcessCountsByThread(processList.running()),
  );
  const manage = () => board() !== null && canManageBoard(board(), props.account);
  const post = () => board() !== null && canPostBoard(board(), props.account);
  const activeFilterCount = () => taskFilterCount(taskFilter());
  const filterActive = () => taskFilterActive(taskFilter());
  const filterLabel = () => (filterActive() ? t("task.filter.active") : t("task.filter.entry"));
  const owner = () => board()?.owner === props.account.id;
  const archived = () => board()?.archived === true;
  const hasArchivedTasks = () => board()?.has_archived_tasks === true || archivedTasks().length > 0;
  const newTaskAvailable = () =>
    tab() === "tasks" &&
    post() &&
    !archived() &&
    !tasksError() &&
    !tasksLoading() &&
    tasks().length > 0;

  // The lane cards read this Board's own Task permission table, so their menu
  // and the Task dialog's header menu never disagree. No extra request is made.
  function taskMenuPermissions(task: TaskView): TaskPermissions | null {
    const current = board();
    if (current === null) return null;
    return taskPermissions({
      kind: "board",
      board: current,
      task,
      account: props.account,
      botOwner: taskBotOwner(task, props.bots),
    });
  }
  const focusAfterFilterCleared = () => focusTaskFilterAfterClear(filterPanel, filterTrigger);
  const boardRequests = createMemo(() =>
    board() === null ? [] : boardRequestsFor(props.attention ?? [], board(), props.account),
  );
  const requestCount = createMemo(() => boardRequests().length);
  const requestEntries = createMemo(() => taskRequestEntries(boardRequests(), tasks()));
  function boardTaskLiveOf(task: TaskView): TaskLiveInfo | null {
    const summary = threadSummaries()[task.thread] ?? threadSummaries()[task.root_message];
    return resolveTaskLiveInfo({
      task,
      summary,
      waiting: (requestEntries()[task.task]?.length ?? 0) > 0,
      runningProcesses: Math.max(
        runningProcessesByThread().get(task.thread) ?? 0,
        runningProcessesByThread().get(task.root_message) ?? 0,
      ),
      liveSourcesReady: threadsLoaded() && summary !== undefined && processList.ready(),
      connectionUncertain: props.connectionUncertain === true,
    });
  }
  function isBoardTaskNotRunning(task: TaskView): boolean {
    return isLiveInfoNotRunning(task, boardTaskLiveOf(task), now());
  }
  const notRunningCount = createMemo(() => tasks().filter(isBoardTaskNotRunning).length);
  const dependentsByTask = createMemo(() => {
    const counts: Record<string, number> = {};
    for (const task of tasks()) {
      if (task.state === "completed" || task.state === "canceled") continue;
      for (const need of task.needs) counts[need] = (counts[need] ?? 0) + 1;
    }
    return counts;
  });
  const attachmentByTask = createMemo(() => {
    const hints: Record<string, { icon: "image" | "file" | "book"; label: string }> = {};
    const safeImage = new Set(["image/png", "image/jpeg", "image/webp", "image/gif"]);
    for (const task of tasks()) {
      const hint = threadHints()[task.thread];
      if (!hint) continue;
      if (hint.file) {
        const file = files()[hint.file];
        if (file && file.chat === props.boardId) {
          const mediaType = file.media_type.split(";")[0]?.trim().toLowerCase();
          hints[task.task] = {
            icon: mediaType && safeImage.has(mediaType) ? "image" : "file",
            label: file.name,
          };
        }
        continue;
      }
      if (hint.page) hints[task.task] = { icon: "book", label: t("boards.task.pageHint") };
    }
    return hints;
  });
  const userName = (id: string) =>
    props.users.find((known) => known.id === id)?.display_name ?? t("group.member");

  // A Task's name is its Thread preview. Until that preview is readable, the
  // Thread keeps a neutral title instead of exposing the internal Task ID.
  const mergedTitles = () => ({ ...archivedTitles(), ...titles() });
  function boardTaskTitle(task: TaskView): string {
    const viewerIsAdmin = props.account.role === "owner" || props.account.role === "admin";
    return taskDisplayTitle(task, mergedTitles(), t("boards.task.untitled"), viewerIsAdmin);
  }

  function commitBoardSnapshot(): void {
    const cache = props.detailCache;
    const token = boardToken;
    const shown = snapshotBoard;
    if (!cache || !token || !boardFresh || !tasksFresh || shown === null) return;
    if (token.boardId !== currentBoardId || currentBoardId !== props.boardId) return;
    cache.commit(currentBoardId, token, {
      board: shown,
      tasks: snapshotTasks,
      titles: snapshotTitles,
      files: snapshotFiles,
      threadHints: snapshotThreadHints,
      replyCounts: snapshotReplyCounts,
      ...(snapshotThreadSummaries !== undefined
        ? { threadSummaries: snapshotThreadSummaries }
        : {}),
    });
  }

  async function loadBoard(boardId = props.boardId, commands = props.commands): Promise<void> {
    const current = ++boardGeneration;
    try {
      const answer = await commands.command("board_show", { board: boardId });
      if (current !== boardGeneration) return;
      if (!answer.standalone) {
        // A legacy Board attached to a Group has no standalone container; it
        // must never be drawn as a Chat or Group surface.
        props.detailCache?.evict(boardId);
        snapshotBoard = null;
        setBoard(null);
        setError(t("boards.legacy"));
        setStatus("error");
        return;
      }
      snapshotBoard = answer;
      setBoard(answer);
      setError(null);
      setStatus("ready");
      if (boardId === currentBoardId && boardId === props.boardId) {
        boardFresh = true;
        commitBoardSnapshot();
      }
    } catch (reason) {
      if (isAccessLost(reason)) props.detailCache?.evict(boardId);
      if (current !== boardGeneration) return;
      if (!isAccessLost(reason)) props.detailCache?.markDirty(boardId);
      setError(boardCommandError(reason));
      setStatus("error");
    }
  }

  // A refused read is usually a momentary connection problem. Retry the Board
  // rather than making the reader leave and find it again.
  async function retry(): Promise<void> {
    setStatus("loading");
    setError(null);
    boardToken = props.detailCache?.beginFetch(props.boardId);
    boardFresh = false;
    tasksFresh = false;
    currentBoardId = props.boardId;
    await Promise.all([loadBoard(), loadTasks()]);
  }

  async function loadTasks(boardId = props.boardId, commands = props.commands): Promise<void> {
    const current = ++taskGeneration;
    try {
      const answer = await commands.command("task_list", { board: boardId });
      if (current !== taskGeneration) return;
      const rows = Array.isArray(answer) ? answer : [];
      snapshotTasks = rows;
      setTasks(rows);
      setTasksError(null);
      applyFocus(rows);
      if (boardId === currentBoardId && boardId === props.boardId) {
        tasksFresh = true;
        commitBoardSnapshot();
      }
      void loadThreads(rows);
      void loadFiles();
    } catch (reason) {
      if (isAccessLost(reason)) props.detailCache?.evict(boardId);
      if (current !== taskGeneration) return;
      if (!isAccessLost(reason)) props.detailCache?.markDirty(boardId);
      setTasksError(boardCommandError(reason));
    } finally {
      if (current === taskGeneration) setTasksLoading(false);
    }
  }

  async function loadArchivedTasks(
    boardId = props.boardId,
    commands = props.commands,
    force = false,
  ): Promise<void> {
    if (!force && (untrack(archivedTasksLoaded) || untrack(archivedTasksLoading))) {
      return;
    }
    const current = ++archivedTaskGeneration;
    setArchivedTasksLoading(true);
    setArchivedTasksError(null);
    try {
      const answer = await commands.command("task_list", { board: boardId, archived: "only" });
      if (current !== archivedTaskGeneration) return;
      const rows = Array.isArray(answer) ? (answer as TaskView[]) : [];
      setArchivedTasks(rows);
      setArchivedTasksLoaded(true);
      setArchivedTasksLoading(false);
      void loadArchivedTitles(rows, boardId, commands);
    } catch (reason) {
      if (current !== archivedTaskGeneration) return;
      setArchivedTasksError(boardCommandError(reason));
      setArchivedTasksLoading(false);
    }
  }

  // An archived Task without an explicit title borrows its Thread preview,
  // which lives only in the archived Thread list. Keep those previews apart
  // from `titles` so the active list's refreshes never overwrite them.
  async function loadArchivedTitles(
    tasks: TaskView[],
    boardId = props.boardId,
    commands = props.commands,
  ): Promise<void> {
    const current = ++archivedTitleGeneration;
    if (!tasks.some((task) => !task.title?.trim())) {
      setArchivedTitles({});
      return;
    }
    try {
      const answer = await loadTaskThreadSummaries(commands, boardId, tasks, true);
      if (current !== archivedTitleGeneration || boardId !== props.boardId) return;
      const next: Record<string, string> = {};
      for (const summary of answer) {
        if (summary.thread.chat !== boardId) continue;
        const preview = plainPreview(summary.thread.preview ?? "");
        if (preview.trim() !== "") next[summary.thread.id] = preview;
      }
      setArchivedTitles(next);
    } catch {
      if (current !== archivedTitleGeneration || boardId !== props.boardId) return;
      setArchivedTitles({});
    }
  }

  async function loadThreads(tasks: readonly TaskView[]): Promise<void> {
    const current = taskGeneration;
    const boardId = props.boardId;
    try {
      const rows = await loadTaskThreadSummaries(props.commands, props.boardId, tasks);
      if (current !== taskGeneration || boardId !== props.boardId) return;
      const summaries = rows.filter((summary) => summary.thread.chat === boardId);
      const nextTitles = Object.fromEntries(
        summaries.map(
          (summary: ThreadSummary) =>
            [summary.thread.id, plainPreview(summary.thread.preview)] as const,
        ),
      );
      const nextReplyCounts = Object.fromEntries(
        summaries.map(
          (summary: ThreadSummary) => [summary.thread.id, summary.thread.reply_count] as const,
        ),
      );
      const nextHints = Object.fromEntries(
        summaries.map((summary: ThreadSummary) => {
          const latest = summary.thread.latest;
          return [
            summary.thread.id,
            {
              file: latest?.file ?? summary.thread.file ?? undefined,
              page: summary.thread.card === "page" || latest?.card === "page",
            },
          ] as const;
        }),
      );
      const nextSummaries = Object.fromEntries(
        summaries.map((summary: ThreadSummary) => [summary.thread.id, summary] as const),
      );
      snapshotTitles = nextTitles;
      snapshotReplyCounts = nextReplyCounts;
      snapshotThreadHints = nextHints;
      snapshotThreadSummaries = nextSummaries;
      setTitles(nextTitles);
      setReplyCounts(nextReplyCounts);
      setThreadHints(nextHints);
      setThreadSummaries(nextSummaries);
      setThreadsLoaded(true);
      commitBoardSnapshot();
    } catch {
      // A Thread preview is decoration: the Task keeps its own id when the
      // summaries cannot be read. Leave `threadsLoaded` false so read failures
      // never masquerade as idle Tasks.
      if (current !== taskGeneration || boardId !== props.boardId) return;
      snapshotThreadHints = {};
      setThreadHints({});
    }
  }

  async function loadFiles(): Promise<void> {
    const current = taskGeneration;
    const boardId = props.boardId;
    try {
      const rows = await props.commands.command("file_list", { chat: props.boardId });
      if (current !== taskGeneration || boardId !== props.boardId) return;
      snapshotFiles = Object.fromEntries(rows.map((file) => [file.id, file]));
      setFiles(snapshotFiles);
      commitBoardSnapshot();
    } catch {
      // A Thread still shows its File rows by id when the names are unavailable.
      if (current !== taskGeneration || boardId !== props.boardId) return;
      snapshotFiles = {};
      snapshotThreadHints = {};
      setFiles({});
      setThreadHints({});
    }
  }

  async function taskForRequest(entry: AttentionEntry): Promise<TaskView | null> {
    const boardId = props.boardId;
    const id = attentionId(entry);
    if (!boardRequests().some((known) => attentionId(known) === id)) return null;
    const direct = locateBoardRequestTask(entry, boardId, tasks());
    if (direct !== null || entry.kind !== "question") return direct;
    try {
      const page = unpackMessagePage(
        await props.commands.command("conversation_read", {
          conversation: boardId,
          message: entry.question.message,
        }),
      );
      if (
        boardId !== props.boardId ||
        !boardRequests().some((known) => attentionId(known) === id)
      ) {
        return null;
      }
      return locateBoardRequestTask(entry, boardId, tasks(), page.messages);
    } catch {
      return null;
    }
  }

  async function openRequest(entry: AttentionEntry): Promise<void> {
    const boardId = props.boardId;
    const id = attentionId(entry);
    if (!boardRequests().some((known) => attentionId(known) === id)) return;
    const task = await taskForRequest(entry);
    if (boardId !== props.boardId) return;
    // The answer, expiry, or a revocation can land while the locator read is
    // in flight. The old row must not navigate to a request that is gone.
    if (!boardRequests().some((known) => attentionId(known) === id)) return;
    if (task === null) {
      requestQueue.show();
      setRequestNotice(t("boards.requests.unlocated"));
      return;
    }
    setRequestNotice(null);
    const fromQueue = requestQueue.open();
    // The Task card takes the request queue's phone step, so Back closes the
    // card onto the Board rather than reopening the queue.
    requestQueue.dismiss();
    presentTask(task, { origin: "queue", replaceHistory: fromQueue });
  }

  // A phone's Back closes the dialog without running its Close control, so
  // the notice clears whenever the queue leaves the screen.
  createEffect(
    () => requestQueue.open(),
    (open) => {
      if (!open) setRequestNotice(null);
    },
  );

  // Opens the place a Search result named: a File in Library, the Board Canvas,
  // a Task by id, or the Task whose Thread carries a searched Message. A
  // Message may be a reply, so the Board's messages name its Thread when the
  // Task list alone cannot.
  function applyFocus(rows: TaskView[]): void {
    const focus = props.focus;
    if (focus === null || focus.request === appliedFocus) return;
    appliedFocus = focus.request;

    // Reveal on a later task, not inside the effect that read the Task list.
    // The components this opens (a Task card, Library) then own their own data
    // reads; mounting them inside a computation would block their writes.
    window.setTimeout(() => {
      if (props.focus?.request !== focus.request) return;
      if (focus.tab !== undefined) setTab(focus.tab);
      if (focus.requests === true) {
        setTab("tasks");
        requestQueue.show();
        setRequestNotice(null);
        if (focus.requestId) {
          const entry = boardRequests().find((known) => attentionId(known) === focus.requestId);
          if (entry) void openRequest(entry);
        }
        return;
      }
      if (focus.file !== null && focus.file !== undefined) {
        setTab("library");
        setLibraryFocus(focus.file);
      }
      if (focus.page !== null && focus.page !== undefined) {
        setTab("library");
        setLibraryPage({ page: focus.page, request: focus.request });
      }
      if (focus.task !== null && focus.task !== undefined) {
        setTab("tasks");
        const wanted = focus.task;
        const boardId = props.boardId;
        const found = rows.find((known) => known.task === wanted || known.thread === wanted);
        // A Task named by a deep link belongs to the Board's own step: the
        // card replaces that step instead of stacking a second one.
        if (found) {
          presentTask(found, {
            origin: "deep-link",
            replaceHistory: true,
            focusMessage: focus.message ?? null,
          });
          return;
        }
        void (async () => {
          const current = () => props.focus?.request === focus.request && props.boardId === boardId;
          try {
            const shown = await props.commands.command("task_show", { task: wanted });
            if (current() && shown.group === boardId) {
              presentTask(shown, {
                origin: "deep-link",
                replaceHistory: true,
                focusMessage: focus.message ?? null,
              });
              return;
            }
          } catch {
            // A Thread root id is not a Task id; the archived list resolves it.
          }
          if (!current()) return;
          try {
            const answer = await props.commands.command("task_list", {
              board: boardId,
              archived: "only",
            });
            if (!current()) return;
            const archived = (Array.isArray(answer) ? (answer as TaskView[]) : []).find(
              (known) =>
                known.task === wanted || known.thread === wanted || known.root_message === wanted,
            );
            if (archived !== undefined) {
              presentTask(archived, {
                origin: "deep-link",
                replaceHistory: true,
                focusMessage: focus.message ?? null,
              });
            }
          } catch {
            // Leave the Board on the Tasks list rather than pretending it opened.
          }
        })();
        return;
      }
      if (focus.message === null || focus.message === undefined) return;
      const message = focus.message;
      const boardId = props.boardId;
      const direct = rows.find(
        (known) => known.thread === message || known.root_message === message,
      );
      if (direct !== undefined) {
        presentTask(direct, { origin: "search", focusMessage: message });
        return;
      }
      void (async () => {
        const current = () => props.focus?.request === focus.request && props.boardId === boardId;
        let thread: string | null = null;
        try {
          const page = unpackMessagePage(
            await props.commands.command("conversation_read", {
              conversation: boardId,
              message,
            }),
          );
          if (!current()) return;
          const found = page.messages.find((known) => known.id === message);
          thread = found?.thread_id ?? found?.id ?? null;
        } catch {
          // The archived list below can still resolve the Message's Thread.
        }
        if (!current()) return;
        if (thread !== null) {
          const task = rows.find(
            (known) => known.thread === thread || known.root_message === thread,
          );
          if (task !== undefined) {
            window.setTimeout(() => {
              if (current()) presentTask(task, { origin: "search", focusMessage: message });
            }, 0);
            return;
          }
        }
        try {
          const answer = await props.commands.command("task_list", {
            board: boardId,
            archived: "only",
          });
          if (!current()) return;
          const archived = (Array.isArray(answer) ? (answer as TaskView[]) : []).find(
            (known) =>
              known.task === message ||
              known.thread === message ||
              known.root_message === message ||
              (thread !== null && (known.thread === thread || known.root_message === thread)),
          );
          if (archived !== undefined) {
            window.setTimeout(() => {
              if (current()) presentTask(archived, { origin: "search", focusMessage: message });
            }, 0);
          }
        } catch {
          // A failed read leaves the Board on the Tasks list rather than
          // pretending the result opened.
        }
      })();
    }, 0);
  }

  // A Task chosen from the Board opens its card above the lanes. The Board
  // keeps the lanes, filter, scroll, and filter choice; closing the card puts
  // focus back on the Task's card, or the list when that card is gone.
  function presentTask(
    task: TaskView,
    options: { origin: TaskOpenOrigin; replaceHistory?: boolean; focusMessage?: string | null },
  ): void {
    setArchiveArmed(false);
    setDeleteArmed(false);
    setFiltersOpen(false);
    setReturnFocus(null);
    returnScroll = bodyElement()?.scrollTop ?? 0;
    returnBoard = props.boardId;
    props.onOpenTask(
      task,
      {
        origin: options.origin,
        replaceHistory: options.replaceHistory,
        initialTitle: boardTaskTitle(task),
        focusMessage: options.focusMessage ?? null,
        outsideFilter: (taskId) =>
          taskFilterActive(taskFilter()) &&
          !tasks().some(
            (known) =>
              known.task === taskId &&
              taskMatchesFilter(known, taskFilter(), isBoardTaskNotRunning),
          ),
        onClosed: (closedTask) => {
          if (returnBoard !== props.boardId) {
            returnBoard = null;
            return;
          }
          returnBoard = null;
          if (tab() !== "tasks") {
            // A request opened over Canvas or Library has no visible lane card.
            moreTrigger?.focus({ preventScroll: true });
            return;
          }
          const scroll = returnScroll;
          setReturnFocus(closedTask);
          window.setTimeout(() => {
            const body = bodyElement();
            if (tab() === "tasks" && body?.isConnected) body.scrollTop = scroll;
          }, 0);
        },
      },
      board() ?? undefined,
    );
  }

  // The explicit "View in its Board" source jump lands on the Task's card.
  // A filter that hid the Task is cleared so the jump reaches it; a Task that
  // is no longer on the Board falls back to the list itself.
  function focusRevealedTask(taskId: string): void {
    if (tab() !== "tasks") {
      setTab("tasks");
      window.setTimeout(() => focusRevealedTask(taskId), 0);
      return;
    }
    const findCard = () =>
      [...(bodyElement()?.querySelectorAll<HTMLButtonElement>("[data-task]") ?? [])].find(
        (known) => known.dataset.task === taskId,
      ) ?? null;
    const focusList = () => {
      bodyElement()?.querySelector<HTMLElement>(".board-lanes")?.focus();
    };
    const card = findCard();
    if (card) {
      card.scrollIntoView?.({ block: "center" });
      card.focus({ preventScroll: true });
      return;
    }
    const known = tasks().find((task) => task.task === taskId);
    if (
      known &&
      taskFilterActive(taskFilter()) &&
      !taskMatchesFilter(known, taskFilter(), isBoardTaskNotRunning)
    ) {
      setTaskFilter(noTaskFilter());
      window.setTimeout(() => {
        const next = findCard();
        if (next) {
          next.scrollIntoView?.({ block: "center" });
          next.focus({ preventScroll: true });
        } else {
          focusList();
        }
      }, 0);
      return;
    }
    focusList();
  }

  // Every Board, Task, Canvas, or Message event re-reads the Board quietly;
  // the first read and a changed Board show the loading state.
  createEffect(
    () => [props.boardId, props.events(), props.openings, props.commands] as const,
    ([id, , , commands], previous) => {
      const changed = previous === undefined || previous[0] !== id;
      boardToken = untrack(() => props.detailCache?.beginFetch(id));
      boardFresh = false;
      tasksFresh = false;
      currentBoardId = id;
      if (changed) {
        setStatus("loading");
        setBoard(null);
        setTab("tasks");
        setTasks([]);
        archivedTaskGeneration += 1;
        archivedTitleGeneration += 1;
        setArchivedTasks([]);
        setArchivedTasksLoaded(false);
        setArchivedTasksLoading(false);
        setArchivedTasksError(null);
        setArchivedTitles({});
        setTasksLoading(true);
        setTasksError(null);
        setTitles({});
        setFiles({});
        setThreadHints({});
        setReplyCounts({});
        setThreadSummaries({});
        setThreadsLoaded(false);
        snapshotBoard = null;
        snapshotTasks = [];
        snapshotTitles = {};
        snapshotFiles = {};
        snapshotThreadHints = {};
        snapshotReplyCounts = {};
        snapshotThreadSummaries = undefined;
        requestQueue.leave();
        setRequestNotice(null);
        setInfoOpen(false);
        setActionError(null);
        setSettingsOpen(false);
        setArchiveArmed(false);
        setDeleteArmed(false);
        setTaskFormOpen(false);
        setEditingTask(null);
        setActionBusy(false);
        setLibraryFocus(null);
        setLibraryPage(null);
        setTaskFilter(noTaskFilter());
        setFiltersOpen(false);
        setReturnFocus(null);
        returnScroll = 0;
        returnBoard = null;
        appliedFocus = 0;
        appliedReveal = 0;
        const cached = untrack(() => props.detailCache?.get(id));
        if (cached) {
          snapshotBoard = cached.board;
          snapshotTasks = cached.tasks;
          snapshotTitles = cached.titles;
          snapshotFiles = cached.files;
          snapshotThreadHints = cached.threadHints;
          snapshotReplyCounts = cached.replyCounts;
          snapshotThreadSummaries = cached.threadSummaries;
          setBoard(cached.board);
          setStatus("ready");
          setError(null);
          setTasks(cached.tasks);
          setTasksLoading(false);
          setTasksError(null);
          setTitles(cached.titles);
          setFiles(cached.files);
          setThreadHints(cached.threadHints);
          setReplyCounts(cached.replyCounts);
          setThreadSummaries(cached.threadSummaries ?? {});
          setThreadsLoaded(cached.threadSummaries !== undefined);
        } else {
          const seedBoard =
            untrack(() =>
              props.boards.find((known) => known.board === id && known.standalone !== false),
            ) ?? null;
          if (seedBoard !== null) {
            snapshotBoard = seedBoard;
            setBoard(seedBoard);
            setStatus("ready");
            setError(null);
            const seedTasks = untrack(() => props.storeTasks?.() ?? []).filter(
              (task) => task.group === id,
            );
            if (untrack(() => props.storeTasksLoaded?.()) === true || seedTasks.length > 0) {
              snapshotTasks = seedTasks;
              setTasks(seedTasks);
              setTasksLoading(false);
              setTasksError(null);
            }
          }
        }
      }
      void loadBoard(id, commands);
      void loadTasks(id, commands);
      if (untrack(archivedTasksLoaded)) void loadArchivedTasks(id, commands, true);
    },
  );

  // A Task the reader chose to see in its Board after closing its card. The
  // focus waits until the Board and its Tasks are in, so the card exists.
  createEffect(
    () => {
      const reveal = props.reveal;
      if (!reveal || reveal.board !== props.boardId) return null;
      if (reveal.request === appliedReveal) return null;
      if (status() !== "ready" || tasksLoading()) return null;
      // Track the Task list and tab so the reveal waits for their render.
      return { reveal, tasks: tasks(), tab: tab() };
    },
    (pending) => {
      if (pending === null) return;
      const reveal = pending.reveal;
      if (reveal.request === appliedReveal) return;
      appliedReveal = reveal.request;
      const wanted = reveal.task;
      window.setTimeout(() => {
        if (props.reveal?.request === reveal.request) props.onClearBoardReveal?.();
        focusRevealedTask(wanted);
      }, 0);
    },
  );

  // A share request opens Board settings once the Board is readable. The
  // request marker is consumed so closing the sheet never reopens it, and an
  // already-open Board still responds to a new share target.
  let appliedShare = 0;
  createEffect(
    () => [props.focus, board() !== null, manage(), props.soloLocal] as const,
    ([focus, readable, canManage, soloLocal]) => {
      if (focus?.openShare !== true) return;
      if (focus.request === appliedShare) return;
      if (!readable) return;
      appliedShare = focus.request;
      props.onClearBoardFocus?.();
      // A reader who asks for the Board's sharing surface sees the Board
      // information instead of an authorization sheet they cannot use.
      if (canManage) openBoardSettings(soloLocal ? "settings" : "share");
      else setInfoOpen(true);
    },
  );

  // The full title, translated tabs, and live actions determine whether a
  // single row fits. Observe the available pane and content, not the layout
  // class we change. A phone always uses the two-row layout.
  createEffect(
    () => (narrow() || status() !== "ready" ? undefined : headerElement()),
    (header) => {
      if (!header || !mainPane || typeof ResizeObserver === "undefined") return;
      const measureHeader = () => {
        if (!header.isConnected) return;
        header.classList.add("is-single");
        if (header.scrollWidth > header.clientWidth) header.classList.remove("is-single");
      };
      const size = new ResizeObserver(measureHeader);
      size.observe(mainPane);
      const content = new MutationObserver(measureHeader);
      content.observe(header, { childList: true, subtree: true, characterData: true });
      document.fonts?.addEventListener?.("loadingdone", measureHeader);
      measureHeader();
      return () => {
        size.disconnect();
        content.disconnect();
        document.fonts?.removeEventListener?.("loadingdone", measureHeader);
        header.classList.remove("is-single");
      };
    },
  );

  onCleanup(() => {
    boardGeneration += 1;
    taskGeneration += 1;
  });

  async function archive(): Promise<void> {
    if (actionBusy() || !manage()) return;
    setActionBusy(true);
    setActionError(null);
    try {
      await props.commands.command("board_archive", { board: props.boardId, archived: true });
      setArchiveArmed(false);
      await loadBoard();
      await props.refreshBoards();
    } catch (reason) {
      setActionError(boardCommandError(reason));
    } finally {
      setActionBusy(false);
    }
  }

  async function restore(): Promise<void> {
    if (actionBusy() || !manage()) return;
    setActionBusy(true);
    setActionError(null);
    try {
      await props.commands.command("board_archive", { board: props.boardId, archived: false });
      await loadBoard();
      await loadTasks();
      await props.refreshBoards();
    } catch (reason) {
      setActionError(boardCommandError(reason));
    } finally {
      setActionBusy(false);
    }
  }

  async function remove(): Promise<void> {
    if (actionBusy() || !owner()) return;
    setActionBusy(true);
    setActionError(null);
    try {
      await props.commands.command("board_delete", { board: props.boardId });
      props.detailCache?.evict(props.boardId);
      await props.refreshBoards();
      props.onBack();
    } catch (reason) {
      setActionError(boardCommandError(reason));
      setActionBusy(false);
    }
  }

  const muteScope = (): NotificationScope => ({ kind: "board", board: props.boardId });
  const muted = () => props.notificationMuted(muteScope());
  const [muteError, setMuteError] = createSignal<string | null>(null);
  async function toggleMute(): Promise<void> {
    if (props.notificationBusy(muteScope())) return;
    setMuteError(null);
    const saved = await props.onNotificationMute(muteScope(), !muted());
    if (!saved) setMuteError(t("notify.error"));
  }

  function armArchive(): void {
    setDeleteArmed(false);
    setArchiveArmed(true);
  }

  function armDelete(): void {
    setArchiveArmed(false);
    setDeleteArmed(true);
  }

  // Lifecycle actions always live behind the Board's More menu: Archive or
  // Restore leads the lifecycle group, and the owner's Delete comes last as the
  // one danger item.
  function lifecycleItems(): ActionMenuItem[] {
    const items: ActionMenuItem[] = [];
    if (manage()) {
      if (!archived()) {
        items.push({
          label: t("boards.archive"),
          icon: "inbox",
          disabled: actionBusy(),
          onSelect: armArchive,
        });
      } else {
        items.push({
          label: t("boards.restore"),
          icon: "repeat",
          disabled: actionBusy(),
          onSelect: () => void restore(),
        });
      }
    }
    if (owner()) {
      items.push({
        label: t("boards.delete"),
        icon: "trash",
        danger: true,
        disabled: actionBusy(),
        onSelect: armDelete,
      });
    }
    return items;
  }

  function openBoardSettings(tab: "settings" | "share"): void {
    setSettingsTab(tab);
    setSettingsOpen(true);
  }

  // One request opens its Task directly when the relation is known; several
  // open the existing queue so the reader chooses, and an unlocated single
  // request falls back to that same queue with its notice.
  function selectRequests(): void {
    const requests = boardRequests();
    const [first] = requests;
    if (first === undefined) return;
    if (requests.length === 1) {
      void openRequest(first);
      return;
    }
    setRequestNotice(null);
    requestQueue.show();
  }

  // The More menu follows the reader's permissions and the pane's size. The
  // notification switch reads its state and busy gate lazily so an async mute
  // changes the same row instead of rebuilding the list and dropping focus.
  const menuItems = createMemo<ActionMenuItem[]>(() => {
    const items: ActionMenuItem[] = [];
    const count = requestCount();
    if (count > 0) {
      items.push({
        label: t("boards.requests.menu"),
        ariaLabel: t("boards.requests.count", { count }),
        icon: "message",
        count,
        "data-board-menu-request": "",
        onSelect: selectRequests,
      });
    }
    items.push({
      label: t("boards.notifications"),
      icon: "bell",
      toggle: true,
      "data-board-menu-notifications": "",
      get checked() {
        return !muted();
      },
      get ariaDisabled() {
        return props.notificationBusy(muteScope());
      },
      onSelect: () => void toggleMute(),
    });
    if (narrow() && !manage()) {
      items.push({
        label: t("boards.info"),
        icon: "info",
        onSelect: () => setInfoOpen(true),
      });
    }
    if (narrow() && manage() && !props.soloLocal) {
      items.push({
        label: t("boards.share"),
        icon: "users",
        onSelect: () => openBoardSettings("share"),
      });
    }
    if (manage() && (narrow() || !props.soloLocal)) {
      items.push({
        label: t("boards.settings.title"),
        icon: "gear",
        onSelect: () => openBoardSettings("settings"),
      });
    }
    items.push(...lifecycleItems());
    return items;
  });

  function requestKindLabel(entry: AttentionEntry): string {
    switch (entry.kind) {
      case "question":
        return t("boards.request.kind.question");
      case "approval":
        return t("boards.request.kind.approval");
      case "credential":
        return t("boards.request.kind.credential");
      case "control_request":
        return t("boards.request.kind.controlRequest");
    }
  }

  function selectTab(next: BoardTab): void {
    setTab(next);
    setFiltersOpen(false);
    setReturnFocus(null);
    returnBoard = null;
  }

  return (
    <Show
      when={status() === "ready" && board()}
      fallback={
        <section class="boards-page board-view" aria-label={t("boards.title")}>
          <Show
            when={status() === "loading"}
            fallback={
              <div class="boards-page__empty">
                <EmptyState
                  align="start"
                  title={error() ?? t("boards.error.notFound")}
                  action={
                    <div class="board-view__recover">
                      <Button variant="primary" onClick={() => void retry()}>
                        {t("boards.retry")}
                      </Button>
                      <Button variant="quiet" onClick={props.onBack}>
                        {t("boards.back")}
                      </Button>
                    </div>
                  }
                />
              </div>
            }
          >
            <LoadingState class="boards-page__empty" label={t("common.loading")} />
          </Show>
        </section>
      }
    >
      {(current) => (
        <section class="boards-page board-view" data-tab={tab()} aria-label={current().name}>
          <div
            class="board-view__mainpane"
            ref={(element) => {
              mainPane = element;
            }}
          >
            <header ref={setHeaderElement} class="board-view__head">
              <div class="board-view__identity">
                <IconButton
                  icon="chevron-left"
                  label={t("boards.back")}
                  class="page__back board-head__back"
                  shape="square"
                  onClick={() => props.onBack()}
                />
                <BoardScopeMenu
                  label={current().name}
                  current={{ kind: "board", boardId: props.boardId }}
                  boards={props.boards}
                  account={props.account}
                  onAllTasks={() => props.onNavigate("all-tasks")}
                  onOpenBoard={(id) => props.onOpenBoard(id)}
                />
              </div>
              <TabBar class="board-view__tabs" label={t("boards.title")}>
                <Tab
                  id="board-tab-tasks"
                  controls="board-panel-tasks"
                  selected={tab() === "tasks"}
                  onClick={() => selectTab("tasks")}
                >
                  {t("boards.tab.tasks")}
                </Tab>
                <Tab
                  id="board-tab-canvas"
                  controls="board-panel-canvas"
                  selected={tab() === "canvas"}
                  onClick={() => selectTab("canvas")}
                >
                  {t("boards.tab.canvas")}
                </Tab>
                <Tab
                  id="board-tab-library"
                  controls="board-panel-library"
                  selected={tab() === "library"}
                  onClick={() => selectTab("library")}
                >
                  {t("boards.tab.library")}
                </Tab>
              </TabBar>
              <div class="board-view__actions page__actions">
                {/* The Board's background processes are the container's, so the
                    top bar reads them without a Thread filter. */}
                <BackgroundProcessPill
                  items={processList.running()}
                  resetKey={`${current().board}/`}
                  commands={props.commands}
                  onOpen={processList.refresh}
                  onChanged={processList.refresh}
                />
                <Show when={!narrow()}>
                  <Show when={!manage()}>
                    <IconButton
                      icon="info"
                      label={t("boards.info")}
                      onClick={() => setInfoOpen(true)}
                    />
                  </Show>
                  <Show when={manage()}>
                    <IconButton
                      icon={props.soloLocal ? "gear" : "share"}
                      label={props.soloLocal ? t("boards.settings.title") : t("boards.share")}
                      onClick={() => openBoardSettings(props.soloLocal ? "settings" : "share")}
                    />
                  </Show>
                </Show>
                <ActionMenu
                  label={t("boards.more", { name: current().name })}
                  items={menuItems()}
                  disabled={actionBusy()}
                  actionShape={narrow() ? "circle" : undefined}
                  actionVariant={narrow() ? "quiet" : undefined}
                  actionClass="board-head__more"
                  onTrigger={(trigger) => {
                    moreTrigger = trigger;
                  }}
                />
              </div>
              <div class="board-view__task-actions">
                <Show when={tab() === "tasks"}>
                  <IconButton
                    icon="filter"
                    size="md"
                    variant="quiet"
                    label={filterLabel()}
                    class={`board-lanes__filter-toggle${
                      filterActive() || filtersOpen() ? " is-active" : ""
                    }`}
                    ref={(element) => {
                      filterTrigger = element;
                    }}
                    ariaExpanded={filtersOpen()}
                    ariaPressed={filterActive()}
                    ariaControls="board-task-filter-panel"
                    badge={
                      activeFilterCount() > 0 ? (
                        <Badge tone="accent" class="board-lanes__filter-count">
                          {activeFilterCount()}
                        </Badge>
                      ) : undefined
                    }
                    onClick={() => setFiltersOpen((open) => !open)}
                  />
                </Show>
                <Show when={newTaskAvailable()}>
                  <Button
                    variant="primary"
                    icon="plus"
                    class="board-view__new-task"
                    ariaLabel={t("boards.newTask")}
                    data-board-new-task=""
                    onClick={() => setTaskFormOpen(true)}
                  >
                    <span class="board-view__new-task-label">{t("boards.newTask")}</span>
                  </Button>
                </Show>
              </div>
            </header>

            <div class="board-view__confirm" hidden={!archiveArmed() && !deleteArmed()}>
              <Show when={manage() && !archived()}>
                <InlineConfirm
                  armed={archiveArmed()}
                  hiddenTrigger
                  tone="neutral"
                  label={t("boards.archive")}
                  confirmLabel={t("boards.archive")}
                  hint={t("boards.archiveConfirm", { name: current().name })}
                  disabled={actionBusy()}
                  fallback={() => moreTrigger}
                  onArm={armArchive}
                  onCancel={() => setArchiveArmed(false)}
                  onConfirm={archive}
                />
              </Show>
              <Show when={owner()}>
                <InlineConfirm
                  armed={deleteArmed()}
                  hiddenTrigger
                  label={t("boards.delete")}
                  confirmLabel={t("boards.delete")}
                  hint={t("boards.deleteConfirm", { name: current().name })}
                  disabled={actionBusy()}
                  fallback={() => moreTrigger}
                  onArm={armDelete}
                  onCancel={() => setDeleteArmed(false)}
                  onConfirm={remove}
                />
              </Show>
            </div>

            <Show when={archived()}>
              <Banner tone="info" class="board-view__note">
                {t("boards.readOnly")} {t("boards.archivedHint")}
              </Banner>
            </Show>
            <Show when={actionError() ?? muteError()}>
              {(said) => (
                <Banner tone="error" class="board-view__banner">
                  {said()}
                </Banner>
              )}
            </Show>

            <Show when={tab() === "tasks" && (filterActive() || filtersOpen())}>
              <div class="board-view__bar">
                <BoardTaskFilter
                  tasks={tasks()}
                  bots={props.bots}
                  deletedBots={current().deleted_bots}
                  filter={taskFilter()}
                  notRunningCount={notRunningCount()}
                  isTaskNotRunning={isBoardTaskNotRunning}
                  open={filtersOpen()}
                  onOpenChange={setFiltersOpen}
                  onFilterChange={setTaskFilter}
                  onFilterCleared={focusAfterFilterCleared}
                  panelRef={(element) => {
                    filterPanel = element;
                  }}
                />
              </div>
            </Show>
            <TabPanel
              class="board-view__body"
              id={`board-panel-${tab()}`}
              labelledBy={`board-tab-${tab()}`}
            >
              <Show when={tab() === "tasks"}>
                <Show when={tasksError()}>
                  {(said) => (
                    <Banner
                      tone="error"
                      class="boards-page__empty"
                      action={
                        <Button variant="quiet" onClick={() => void loadTasks()}>
                          {t("boards.retry")}
                        </Button>
                      }
                    >
                      {said()}
                    </Banner>
                  )}
                </Show>
                <Show when={!tasksError() && tasksLoading()}>
                  <LoadingState class="boards-page__empty" label={t("common.loading")} />
                </Show>
                <Show when={!tasksError() && !tasksLoading()}>
                  <Show
                    when={tasks().length > 0 || hasArchivedTasks()}
                    fallback={
                      <div class="boards-page__empty">
                        <EmptyState
                          align="start"
                          title={t("boards.tasksEmpty")}
                          description={
                            archived() ? t("boards.readOnly") : t("boards.tasksEmpty.text")
                          }
                          action={
                            <Show when={post() && !archived()}>
                              <Button variant="primary" onClick={() => setTaskFormOpen(true)}>
                                {t("boards.newTask")}
                              </Button>
                            </Show>
                          }
                        />
                      </div>
                    }
                  >
                    <BoardTaskLanes
                      containerKey={props.boardId}
                      tasks={tasks()}
                      archivedTasks={archivedTasks()}
                      archivedTasksLoaded={archivedTasksLoaded()}
                      archivedTasksLoading={archivedTasksLoading()}
                      archivedTasksError={archivedTasksError()}
                      onLoadArchived={(force) =>
                        loadArchivedTasks(props.boardId, props.commands, force)
                      }
                      onArchiveCompleted={async () => {
                        await props.commands.command("task_archive_completed", {
                          chat: props.boardId,
                        });
                        await loadTasks();
                        if (archivedTasksLoaded())
                          await loadArchivedTasks(props.boardId, props.commands, true);
                        void props.refreshBoards();
                      }}
                      onCreateTask={post() && !archived() ? () => setTaskFormOpen(true) : undefined}
                      emptyTitle={t("boards.tasksEmpty")}
                      emptyDescription={
                        archived() ? t("boards.readOnly") : t("boards.tasksEmpty.text")
                      }
                      titles={mergedTitles()}
                      bots={props.bots}
                      deletedBots={current().deleted_bots}
                      filter={taskFilter()}
                      requestEntries={requestEntries()}
                      dependentsByTask={dependentsByTask()}
                      threadReplyCountOf={(task) =>
                        replyCounts()[task.thread] ?? replyCounts()[task.root_message] ?? 0
                      }
                      threadUnreadOf={(task) =>
                        Boolean(
                          props.unreadThreads?.[task.thread] ??
                            props.unreadThreads?.[task.root_message],
                        )
                      }
                      liveOf={boardTaskLiveOf}
                      workPlanOf={(task) => {
                        const store = props.workPlans;
                        if (store?.hasSurface(task.group, task.thread)) {
                          return store.summaryOf(task.group, task.thread);
                        }
                        return task.work_plan_summary ?? null;
                      }}
                      attachmentOf={(task) => attachmentByTask()[task.task] ?? null}
                      account={props.account}
                      commands={props.commands}
                      permissionsOf={taskMenuPermissions}
                      onEdit={(task) => setEditingTask(task)}
                      onTaskChanged={() => {
                        void loadTasks();
                        if (archivedTasksLoaded()) {
                          void loadArchivedTasks(props.boardId, props.commands, true);
                        }
                        void props.refreshBoards();
                      }}
                      onFilterChange={(filter) => setTaskFilter(filter)}
                      onFilterCleared={focusAfterFilterCleared}
                      onOpen={(task) => presentTask(task, { origin: "board" })}
                      restoreFocus={returnFocus()}
                      onFocusRestored={() => setReturnFocus(null)}
                    />
                  </Show>
                </Show>
              </Show>
              <Show when={tab() === "canvas"}>
                <BoardCanvas
                  board={current()}
                  account={props.account}
                  users={props.users}
                  bots={props.bots}
                  commands={props.commands}
                  onCanvasSaved={(saved) => {
                    snapshotBoard =
                      snapshotBoard !== null && snapshotBoard.board === current().board
                        ? {
                            ...snapshotBoard,
                            canvas: saved,
                            canvas_present: saved.content.trim() !== "",
                          }
                        : snapshotBoard;
                    setBoard((shown) =>
                      shown && shown.board === current().board
                        ? {
                            ...shown,
                            canvas: saved,
                            canvas_present: saved.content.trim() !== "",
                          }
                        : shown,
                    );
                    commitBoardSnapshot();
                  }}
                />
              </Show>
              <Show when={tab() === "library"}>
                <BoardLibrary
                  board={current()}
                  boards={props.boards}
                  account={props.account}
                  users={props.users}
                  groups={props.groups}
                  soloLocal={props.soloLocal}
                  publicPagesEnabled={props.publicPagesEnabled}
                  commands={props.commands}
                  events={props.events}
                  pageEvents={props.pageEvents}
                  focusFile={libraryFocus()}
                  focusPage={libraryPage()}
                />
              </Show>
            </TabPanel>
          </div>

          <Show when={requestQueue.open()}>
            <DialogShell
              title={t("boards.requests.title")}
              closeLabel={t("common.close")}
              size="md"
              onClose={() => {
                requestQueue.close();
                setRequestNotice(null);
              }}
            >
              <Show when={requestNotice()}>
                {(said) => (
                  <Banner tone="error" class="board-view__request-notice">
                    {said()}
                  </Banner>
                )}
              </Show>
              <Show
                when={boardRequests().length > 0}
                fallback={
                  <EmptyState
                    class="board-view__request-empty"
                    size="sm"
                    title={t("boards.requests.empty")}
                  />
                }
              >
                <ul class="board-view__request-list">
                  <For each={boardRequests()}>
                    {(entry) => (
                      <li>
                        <button
                          class="board-view__request-row"
                          type="button"
                          data-board-request={attentionId(entry)}
                          onClick={() => void openRequest(entry)}
                        >
                          <span class="board-view__request-meta">
                            <strong>{entry.botName || t("group.member")}</strong>
                            <span>{requestKindLabel(entry)}</span>
                          </span>
                          <span class="board-view__request-summary">
                            {boardRequestSummary(entry)}
                          </span>
                          <Icon name="chevron-right" size="sm" class="board-view__request-open" />
                        </button>
                      </li>
                    )}
                  </For>
                </ul>
              </Show>
            </DialogShell>
          </Show>

          <Show when={infoOpen()}>
            <DialogShell
              title={t("boards.info.title")}
              closeLabel={t("common.close")}
              size="sm"
              onClose={() => setInfoOpen(false)}
            >
              <div class="board-view__info">
                <div class="board-view__info-head">
                  <span class="board-view__info-icon" aria-hidden="true">
                    <Icon name="kanban" size="md" />
                  </span>
                  <div class="board-view__info-titles">
                    <strong class="board-view__info-name">{current().name}</strong>
                    <p class="board-view__info-line">
                      <Show when={!props.soloLocal}>{userName(current().owner)} · </Show>
                      {t("boards.created", { when: dateTimeLabel(current().created) })}
                    </p>
                  </div>
                </div>
                <Show when={current().description}>
                  {(description) => <p class="board-view__info-description">{description()}</p>}
                </Show>
                <Show when={archived() || current().tags.length > 0}>
                  <div class="board-view__tags">
                    <Show when={archived()}>
                      <Badge tone="accent">{t("boards.archived")}</Badge>
                    </Show>
                    <For each={current().tags}>{(tag) => <Badge>{tag}</Badge>}</For>
                  </div>
                </Show>
              </div>
            </DialogShell>
          </Show>

          <Show when={settingsOpen() && board()}>
            {(shown) => (
              <BoardSettingsSheet
                board={shown}
                account={props.account}
                users={props.users}
                soloLocal={props.soloLocal}
                bots={props.bots}
                computers={props.computers}
                commands={props.commands}
                initialTab={settingsTab()}
                onRefresh={async () => {
                  await loadBoard();
                }}
                onOpenAutomations={() => {
                  setSettingsOpen(false);
                  props.onNavigate("automations");
                }}
                onClose={() => setSettingsOpen(false)}
              />
            )}
          </Show>

          <Show when={taskFormOpen() && board()}>
            {(shown) => (
              <Loading fallback={null}>
                <TaskFormSheet
                  mode="create"
                  group={shown()}
                  tasks={tasks()}
                  titles={mergedTitles()}
                  bots={props.bots}
                  commands={props.commands}
                  onClose={() => setTaskFormOpen(false)}
                  onSaved={() => {
                    setTaskFormOpen(false);
                    void loadTasks();
                    void props.refreshBoards();
                  }}
                />
              </Loading>
            )}
          </Show>

          <Show when={editingTask() !== null && board()}>
            {(shown) => (
              <Loading fallback={null}>
                <TaskFormSheet
                  mode="edit"
                  group={shown()}
                  task={editingTask() ?? undefined}
                  tasks={tasks()}
                  titles={mergedTitles()}
                  bots={props.bots}
                  commands={props.commands}
                  onClose={() => setEditingTask(null)}
                  onSaved={() => {
                    setEditingTask(null);
                    void loadTasks();
                    void props.refreshBoards();
                  }}
                />
              </Loading>
            )}
          </Show>
        </section>
      )}
    </Show>
  );
}
