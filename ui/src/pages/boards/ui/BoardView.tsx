import { createEffect, createMemo, createSignal, For, onCleanup, Show } from "solid-js";
import type {
  Account,
  AttentionEntry,
  BoardView as Board,
  Bot,
  Commands,
  Computer,
  FileSummary,
  NotificationScope,
  TaskView,
  ThreadSummary,
  User,
  VaultEntry,
  VaultRequest,
} from "@/shared/api";
import { unpackMessagePage } from "@/shared/api";
import { t } from "@/shared/i18n";
import {
  attentionId,
  type BoardFocusRequest,
  boardRequestSummary,
  boardRequestsFor,
  canManageBoard,
  canPostBoard,
  locateBoardRequestTask,
  noTaskFilter,
  type TaskFilter,
  taskFilterActive,
} from "@/shared/lib/domain";
import { dateTimeLabel, plainPreview } from "@/shared/lib/format";
import { createMediaQuery, createNarrowViewport } from "@/shared/lib/interaction";
import type { ActionTarget } from "@/shared/lib/navigation";
import { createHistoryDialog } from "@/shared/lib/navigation";
import ActionMenu, { type ActionMenuItem } from "@/shared/ui/ActionMenu";
import { BackgroundProcessesPill } from "@/shared/ui/BackgroundProcesses";
import Badge from "@/shared/ui/Badge";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import DialogShell from "@/shared/ui/DialogShell";
import EmptyState from "@/shared/ui/EmptyState";
import Icon from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import PageHeader from "@/shared/ui/PageHeader";
import { LoadingState } from "@/shared/ui/Spinner";
import TabBar, { Tab } from "@/shared/ui/TabBar";
import TaskFormSheet from "@/shared/ui/TaskFormSheet";
import { BoardTaskLanes } from "@/shared/ui/TaskList";
import { boardCommandError } from "../model/errors";
import BoardCanvas from "./BoardCanvas";
import BoardLibrary from "./BoardLibrary";
import BoardSettingsSheet from "./BoardSettingsSheet";
import BoardThread from "./BoardThread";
import "./BoardsPage.css";

type BoardTab = "tasks" | "canvas" | "library";

interface BoardViewProps {
  boardId: string;
  // The Task whose Thread is open, owned by the route so phone Back closes it.
  taskId: string | null;
  onOpenTask: (task: string, replace?: boolean) => void;
  onCloseTask: () => void;
  // Where a Search result lands inside this Board, once.
  focus: BoardFocusRequest | null;
  account: Account;
  // A one-person Local Deployment keeps Board settings and Bots while dropping
  // every human sharing surface; its settings entry says what it opens.
  soloLocal?: boolean;
  // Whether the Space serves public Pages, so a Page viewer may offer an
  // owner a public read-only link.
  publicPagesEnabled?: boolean;
  // Every readable Board, so a Page in Library names its Board.
  boards: Board[];
  users: User[];
  bots: Bot[];
  computers: Computer[];
  // Every credential request the page knows; the Board's own are shown here.
  credentials: VaultRequest[];
  // The caller's answerable requests across readable Boards.
  attention?: AttentionEntry[];
  // The latest answer another client reported for an Approval, by approval.
  approvalDecisions?: () => Record<string, { decided: boolean; lasting?: boolean }>;
  vaultEntries: VaultEntry[];
  // Re-reads the User's Vault after a Board Credential Card answers.
  onVaultChanged: () => void;
  // Opens the Bot's own Chat, where a Control request's Screen is shown.
  onOpenBotChat: (bot: string) => void;
  // Opens Settings → Approvals from a waiting Approval Card.
  onOpenApprovalsSettings?: () => void;
  commands: Commands;
  // Moves when a Board, Task, Canvas, or Message event arrives.
  events: () => number;
  openings: number;
  pageEvents: number;
  notificationMuted: (scope: NotificationScope) => boolean;
  notificationBusy: (scope: NotificationScope) => boolean;
  onNotificationMute: (scope: NotificationScope, muted: boolean) => Promise<boolean>;
  refreshBoards: () => Promise<boolean>;
  onBack: () => void;
  // Moves when the record reports an invitation or member change.
  peopleEvents?: number;
  // Opens an action Card's target.
  onOpenAction?: (target: ActionTarget) => Promise<string | null> | string | null;
  // Consumes a Board focus request once this open Board applied it.
  onClearBoardFocus?: () => void;
}

// One standalone Board: its Tasks, Canvas, and Library. The Board is a
// container of its own; a Task's Thread opens inside it, never as a Chat or
// Group, and an archived Board stays readable with every write withheld.
export default function BoardView(props: BoardViewProps) {
  const [board, setBoard] = createSignal<Board | null>(null);
  const [status, setStatus] = createSignal<"loading" | "ready" | "error">("loading");
  const [error, setError] = createSignal<string | null>(null);
  const [tasks, setTasks] = createSignal<TaskView[]>([]);
  const [tasksLoading, setTasksLoading] = createSignal(true);
  const [tasksError, setTasksError] = createSignal<string | null>(null);
  const [titles, setTitles] = createSignal<Record<string, string>>({});
  const [files, setFiles] = createSignal<Record<string, FileSummary>>({});
  const [threadHints, setThreadHints] = createSignal<
    Record<string, { file?: string; page?: boolean }>
  >({});
  const [tab, setTab] = createSignal<BoardTab>("tasks");
  const [threadSnapshot, setThreadSnapshot] = createSignal<TaskView | null>(null);
  const [taskFormOpen, setTaskFormOpen] = createSignal(false);
  const [settingsOpen, setSettingsOpen] = createSignal(false);
  const [settingsTab, setSettingsTab] = createSignal<"settings" | "share">("settings");
  const [requestNotice, setRequestNotice] = createSignal<string | null>(null);
  const [infoOpen, setInfoOpen] = createSignal(false);
  // The Task narrowing lives above the lanes so opening a Thread and coming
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
  const [archiveArmed, setArchiveArmed] = createSignal(false);
  const [deleteArmed, setDeleteArmed] = createSignal(false);
  const [actionBusy, setActionBusy] = createSignal(false);
  const [actionError, setActionError] = createSignal<string | null>(null);
  const narrow = createNarrowViewport();
  const requestQueue = createHistoryDialog({ isMobile: narrow, key: "BoardRequests" });
  const wideViewport = createMediaQuery("(min-width: 1280px)");
  let boardGeneration = 0;
  let taskGeneration = 0;
  let moreTrigger: HTMLButtonElement | undefined;
  let bodyElement: HTMLDivElement | undefined;
  let returnScroll = 0;
  let returnBoard: string | null = null;

  const manage = () => board() !== null && canManageBoard(board(), props.account);
  const post = () => board() !== null && canPostBoard(board(), props.account);
  const owner = () => board()?.owner === props.account.id;
  const archived = () => board()?.archived === true;
  const openTask = createMemo(() => {
    const id = props.taskId;
    if (id === null) return null;
    return (
      tasks().find((task) => task.task === id || task.thread === id) ??
      (threadSnapshot()?.task === id ? threadSnapshot() : null)
    );
  });
  const boardRequests = createMemo(() =>
    board() === null ? [] : boardRequestsFor(props.attention ?? [], board(), props.account),
  );
  const firstRequestSummary = () => {
    const [first] = boardRequests();
    return first ? boardRequestSummary(first) : "";
  };
  const docked = () => !narrow() && wideViewport() && openTask() !== null && tab() === "tasks";
  const requestsByTask = createMemo(() => {
    const counts: Record<string, number> = {};
    for (const entry of boardRequests()) {
      const task = locateBoardRequestTask(entry, props.boardId, tasks());
      if (task) counts[task.task] = (counts[task.task] ?? 0) + 1;
    }
    return counts;
  });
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
  function boardTaskTitle(task: TaskView): string {
    const preview = titles()[task.root_message] ?? titles()[task.thread];
    return preview !== undefined && preview.trim() !== "" ? preview : t("boards.task.untitled");
  }

  async function loadBoard(boardId = props.boardId, commands = props.commands): Promise<void> {
    const current = ++boardGeneration;
    try {
      const answer = await commands.command("board_show", { board: boardId });
      if (current !== boardGeneration) return;
      if (!answer.standalone) {
        // A legacy Board attached to a Group has no standalone container; it
        // must never be drawn as a Chat or Group surface.
        setBoard(null);
        setError(t("boards.legacy"));
        setStatus("error");
        return;
      }
      setBoard(answer);
      setError(null);
      setStatus("ready");
    } catch (reason) {
      if (current !== boardGeneration) return;
      setError(boardCommandError(reason));
      setStatus("error");
    }
  }

  // A refused read is usually a momentary connection problem. Retry the Board
  // rather than making the reader leave and find it again.
  async function retry(): Promise<void> {
    setStatus("loading");
    setError(null);
    await Promise.all([loadBoard(), loadTasks()]);
  }

  async function loadTasks(boardId = props.boardId, commands = props.commands): Promise<void> {
    const current = ++taskGeneration;
    try {
      const answer = await commands.command("task_list", { board: boardId });
      if (current !== taskGeneration) return;
      const rows = Array.isArray(answer) ? answer : [];
      setTasks(rows);
      setTasksError(null);
      applyFocus(rows);
      void loadThreads();
      void loadFiles();
    } catch (reason) {
      if (current !== taskGeneration) return;
      setTasksError(boardCommandError(reason));
    } finally {
      if (current === taskGeneration) setTasksLoading(false);
    }
  }

  async function loadThreads(): Promise<void> {
    const current = taskGeneration;
    const boardId = props.boardId;
    try {
      const rows = await props.commands.command("group_threads_list", { group: props.boardId });
      if (current !== taskGeneration || boardId !== props.boardId) return;
      const summaries = (Array.isArray(rows) ? rows : []).filter(
        (summary: ThreadSummary) => summary.thread.chat === boardId,
      );
      setTitles(
        Object.fromEntries(
          summaries.map(
            (summary: ThreadSummary) =>
              [summary.thread.id, plainPreview(summary.thread.preview)] as const,
          ),
        ),
      );
      setThreadHints(
        Object.fromEntries(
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
        ),
      );
    } catch {
      // A Thread preview is decoration: the Task keeps its own id when the
      // summaries cannot be read.
      if (current !== taskGeneration || boardId !== props.boardId) return;
      setThreadHints({});
    }
  }

  async function loadFiles(): Promise<void> {
    const current = taskGeneration;
    const boardId = props.boardId;
    try {
      const rows = await props.commands.command("file_list", { chat: props.boardId });
      if (current !== taskGeneration || boardId !== props.boardId) return;
      setFiles(Object.fromEntries(rows.map((file) => [file.id, file])));
    } catch {
      // A Thread still shows its File rows by id when the names are unavailable.
      if (current !== taskGeneration || boardId !== props.boardId) return;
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
    requestQueue.dismiss();
    openThread(task, fromQueue);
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
    // The components this opens (a Thread, Library) then own their own data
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
        return;
      }
      if (focus.message === null || focus.message === undefined) return;
      const message = focus.message;
      const direct = rows.find(
        (known) => known.thread === message || known.root_message === message,
      );
      if (direct !== undefined) {
        openThread(direct);
        return;
      }
      void (async () => {
        try {
          const page = unpackMessagePage(
            await props.commands.command("conversation_read", {
              conversation: props.boardId,
              message,
            }),
          );
          if (props.focus?.request !== focus.request) return;
          const found = page.messages.find((known) => known.id === message);
          const thread = found?.thread_id ?? found?.id ?? null;
          if (thread === null) return;
          const task = rows.find(
            (known) => known.thread === thread || known.root_message === thread,
          );
          if (task === undefined) return;
          window.setTimeout(() => {
            if (props.focus?.request === focus.request) openThread(task);
          }, 0);
        } catch {
          // A failed read leaves the Board on the Tasks list rather than
          // pretending the result opened.
        }
      })();
    }, 0);
  }

  // Every Board, Task, Canvas, or Message event re-reads the Board quietly;
  // the first read and a changed Board show the loading state.
  createEffect(
    () => [props.boardId, props.events(), props.openings, props.commands] as const,
    ([id, , , commands], previous) => {
      const changed = previous === undefined || previous[0] !== id;
      if (changed) {
        setStatus("loading");
        setBoard(null);
        setTab("tasks");
        setThreadSnapshot(null);
        setTasks([]);
        setTasksLoading(true);
        setTitles({});
        setFiles({});
        setThreadHints({});
        requestQueue.leave();
        setRequestNotice(null);
        setInfoOpen(false);
        setActionError(null);
        setSettingsOpen(false);
        setArchiveArmed(false);
        setDeleteArmed(false);
        setTaskFormOpen(false);
        setActionBusy(false);
        setLibraryFocus(null);
        setLibraryPage(null);
        setTaskFilter(noTaskFilter());
        setFiltersOpen(false);
        setReturnFocus(null);
        returnScroll = 0;
        returnBoard = null;
        appliedFocus = 0;
      }
      void loadBoard(id, commands);
      void loadTasks(id, commands);
    },
  );

  // A share request opens Board settings once the Board is readable. The
  // request marker is consumed so closing the sheet never reopens it, and an
  // already-open Board still responds to a new share target.
  let appliedShare = 0;
  createEffect(
    () => [props.focus, board() !== null, manage()] as const,
    ([focus, readable, canManage]) => {
      if (focus?.openShare !== true) return;
      if (focus.request === appliedShare) return;
      if (!readable) return;
      appliedShare = focus.request;
      props.onClearBoardFocus?.();
      if (canManage) setSettingsOpen(true);
    },
  );

  onCleanup(() => {
    boardGeneration += 1;
    taskGeneration += 1;
  });

  function openThread(task: TaskView, replaceHistory = false) {
    setArchiveArmed(false);
    setDeleteArmed(false);
    setFiltersOpen(false);
    returnScroll = bodyElement?.scrollTop ?? 0;
    returnBoard = props.boardId;
    setReturnFocus(task.task);
    setThreadSnapshot(task);
    props.onOpenTask(task.task, replaceHistory);
  }

  // Back closes at once; the lanes and their cached Tasks show immediately.
  // Focus and the list position are restored by the effects below, and the
  // Board's own quiet refresh keeps the lanes current without blocking Back.
  function closeThread(): void {
    props.onCloseTask();
  }

  createEffect(
    () => [props.taskId, props.boardId] as const,
    ([task, boardId], previous) => {
      if (previous === undefined || previous[0] === null || task !== null) return;
      // A Board switch resets the saved position before this runs; never
      // carry one Board's scroll into another Board's list.
      if (returnBoard !== boardId) {
        returnBoard = null;
        return;
      }
      const scroll = returnScroll;
      returnBoard = null;
      window.setTimeout(() => {
        if (tab() === "tasks" && bodyElement?.isConnected) bodyElement.scrollTop = scroll;
      }, 0);
    },
  );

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

  // Lifecycle actions always live behind one More menu: the Board head keeps
  // notifications and Share direct, Archive or Restore leads the menu, and the
  // owner's Delete comes last as the one danger item.
  function lifecycleItems(): ActionMenuItem[] {
    const items: ActionMenuItem[] = [];
    if (manage()) {
      if (!archived()) {
        items.push({
          label: t("boards.archive"),
          disabled: actionBusy(),
          onSelect: armArchive,
        });
      } else {
        items.push({
          label: t("boards.restore"),
          disabled: actionBusy(),
          onSelect: () => void restore(),
        });
      }
    }
    if (owner()) {
      items.push({
        label: t("boards.delete"),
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

  function overflowItems(): ActionMenuItem[] {
    const items: ActionMenuItem[] = [];
    if (!manage()) {
      items.push({
        label: t("boards.info"),
        icon: "info",
        onSelect: () => setInfoOpen(true),
      });
    }
    items.push({
      label: muted() ? t("boards.unmute") : t("boards.mute"),
      icon: "bell",
      disabled: props.notificationBusy(muteScope()),
      onSelect: () => void toggleMute(),
    });
    if (manage()) {
      if (!props.soloLocal) {
        items.push({
          label: t("boards.share"),
          icon: "users",
          onSelect: () => openBoardSettings("share"),
        });
      }
      items.push({
        label: t("boards.settings.title"),
        icon: "gear",
        onSelect: () => openBoardSettings("settings"),
      });
    }
    items.push(...lifecycleItems());
    return items;
  }

  function headerMenuItems(): ActionMenuItem[] {
    const items: ActionMenuItem[] = [];
    if (manage() && !props.soloLocal) {
      items.push({
        label: t("boards.settings.title"),
        icon: "gear",
        onSelect: () => openBoardSettings("settings"),
      });
    }
    items.push(...lifecycleItems());
    return items;
  }

  function requestKindLabel(entry: AttentionEntry): string {
    switch (entry.kind) {
      case "question":
        return t("boards.request.kind.question");
      case "approval":
        return t("boards.request.kind.approval");
      case "credential":
        return t("boards.request.kind.credential");
      case "takeover":
        return t("boards.request.kind.takeover");
    }
  }

  function selectTab(next: BoardTab): void {
    setTab(next);
    setFiltersOpen(false);
    setReturnFocus(null);
    returnBoard = null;
    props.onCloseTask();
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
        <section
          class={`boards-page board-view${docked() ? " board-view--docked" : ""}`}
          data-tab={tab()}
          aria-label={current().name}
        >
          {/* A phone shows one surface at a time: the Thread is that surface,
              with its own Back, title, and menu. The Board's head returns when
              the reader comes back to the Task list. */}
          <Show when={!narrow() || openTask() === null}>
            <div class="board-view__mainpane">
              <PageHeader
                class="board-view__head"
                title={current().name}
                titleExtra={
                  <Show when={boardRequests().length > 0 && !archived()}>
                    <Button
                      variant="quiet"
                      class="board-view__request-callout"
                      data-board-request-callout=""
                      ariaLabel={t("boards.requests.count", { count: boardRequests().length })}
                      onClick={() => {
                        setRequestNotice(null);
                        requestQueue.show();
                      }}
                    >
                      <Badge tone="accent" class="board-view__request-count">
                        {boardRequests().length}
                      </Badge>
                      <span class="board-view__request-label">{t("boards.requests.title")}</span>
                      <span class="board-view__request-cue">{firstRequestSummary()}</span>
                      <Icon name="chevron-right" size="sm" class="board-view__request-go" />
                    </Button>
                  </Show>
                }
                sub={
                  current().description ? (
                    <span class="board-view__description" data-board-description>
                      {current().description}
                    </span>
                  ) : undefined
                }
                measure="wide"
                backLabel={t("boards.back")}
                onBack={props.onBack}
                actions={
                  <>
                    {/* The Board's background processes are the container's, so the
                    top bar reads them without a Thread filter. */}
                    <BackgroundProcessesPill commands={props.commands} chat={current().board} />
                    <Show
                      when={!narrow()}
                      fallback={
                        <ActionMenu
                          label={t("boards.more", { name: current().name })}
                          items={overflowItems()}
                          disabled={actionBusy()}
                          onTrigger={(trigger) => {
                            moreTrigger = trigger;
                          }}
                        />
                      }
                    >
                      <div class="board-view__actions">
                        <Show when={!manage()}>
                          <IconButton
                            icon="info"
                            label={t("boards.info")}
                            onClick={() => setInfoOpen(true)}
                          />
                        </Show>
                        <IconButton
                          icon="bell"
                          label={muted() ? t("boards.unmute") : t("boards.mute")}
                          ariaPressed={muted()}
                          disabled={props.notificationBusy(muteScope())}
                          onClick={() => void toggleMute()}
                        />
                        <Show when={manage()}>
                          <Button
                            variant="quiet"
                            onClick={() =>
                              openBoardSettings(props.soloLocal ? "settings" : "share")
                            }
                          >
                            {props.soloLocal ? t("boards.settings.title") : t("boards.share")}
                          </Button>
                        </Show>
                        <Show when={headerMenuItems().length > 0}>
                          <ActionMenu
                            label={t("boards.more", { name: current().name })}
                            items={headerMenuItems()}
                            disabled={actionBusy()}
                            onTrigger={(trigger) => {
                              moreTrigger = trigger;
                            }}
                          />
                        </Show>
                      </div>
                    </Show>
                  </>
                }
              />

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

              <Show when={openTask() === null || docked()}>
                <div class="board-view__bar">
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
                  <div class="board-view__bar-actions">
                    <Show when={tab() === "tasks"}>
                      <button
                        class={`chip chip--button board-lanes__filter-toggle${
                          taskFilterActive(taskFilter()) || filtersOpen() ? " is-active" : ""
                        }`}
                        type="button"
                        aria-label={
                          taskFilterActive(taskFilter())
                            ? t("task.filter.active")
                            : t("task.filter.entry")
                        }
                        aria-expanded={filtersOpen() ? "true" : "false"}
                        aria-controls="board-task-filter-panel"
                        onClick={() => setFiltersOpen((open) => !open)}
                      >
                        <Icon name="filter" size="sm" />
                        <span>
                          {taskFilterActive(taskFilter())
                            ? t("task.filter.active")
                            : t("task.filter.entry")}
                        </span>
                      </button>
                    </Show>
                    <Show
                      when={
                        tab() === "tasks" &&
                        post() &&
                        !archived() &&
                        !tasksError() &&
                        !tasksLoading() &&
                        tasks().length > 0
                      }
                    >
                      <Button
                        variant={docked() ? "quiet" : "primary"}
                        onClick={() => setTaskFormOpen(true)}
                      >
                        {t("boards.newTask")}
                      </Button>
                    </Show>
                  </div>
                </div>
                <div
                  class="board-view__body"
                  id={`board-panel-${tab()}`}
                  role="tabpanel"
                  aria-labelledby={`board-tab-${tab()}`}
                  ref={(element) => {
                    bodyElement = element;
                  }}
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
                        when={tasks().length > 0}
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
                          tasks={tasks()}
                          titles={titles()}
                          bots={props.bots}
                          deletedBots={current().deleted_bots}
                          filter={taskFilter()}
                          filtersOpen={filtersOpen()}
                          onFiltersOpenChange={setFiltersOpen}
                          selectedTask={openTask()?.task ?? null}
                          requestsByTask={requestsByTask()}
                          dependentsByTask={dependentsByTask()}
                          attachmentOf={(task) => attachmentByTask()[task.task] ?? null}
                          onFilterChange={(filter) => setTaskFilter(filter)}
                          onOpen={openThread}
                          // In the docked view the lanes stay mounted while
                          // the Thread opens. Handing them the wish then would
                          // focus the card behind the Thread and consume the
                          // wish before the Thread's Back needs it.
                          restoreFocus={docked() && props.taskId !== null ? null : returnFocus()}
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
                        setBoard((shown) =>
                          shown && shown.board === current().board
                            ? {
                                ...shown,
                                canvas: saved,
                                canvas_present: saved.content.trim() !== "",
                              }
                            : shown,
                        );
                      }}
                    />
                  </Show>
                  <Show when={tab() === "library"}>
                    <BoardLibrary
                      board={current()}
                      boards={props.boards}
                      account={props.account}
                      users={props.users}
                      soloLocal={props.soloLocal}
                      publicPagesEnabled={props.publicPagesEnabled}
                      commands={props.commands}
                      events={props.events}
                      pageEvents={props.pageEvents}
                      focusFile={libraryFocus()}
                      focusPage={libraryPage()}
                    />
                  </Show>
                </div>
              </Show>
            </div>
          </Show>

          <Show when={openTask()}>
            {(task) => (
              <div
                class={`board-view__detailpane${docked() ? " board-view__detailpane--docked" : ""}`}
              >
                <BoardThread
                  board={current()}
                  boards={props.boards}
                  task={task()}
                  title={boardTaskTitle(task())}
                  account={props.account}
                  users={props.users}
                  soloLocal={props.soloLocal}
                  publicPagesEnabled={props.publicPagesEnabled}
                  bots={props.bots}
                  computers={props.computers}
                  credentials={props.credentials}
                  approvalDecisions={props.approvalDecisions}
                  vaultEntries={props.vaultEntries}
                  onVaultChanged={props.onVaultChanged}
                  onOpenBotChat={props.onOpenBotChat}
                  onOpenApprovalsSettings={props.onOpenApprovalsSettings}
                  files={files()}
                  tasks={tasks()}
                  titles={titles()}
                  commands={props.commands}
                  events={props.events}
                  pageEvents={props.pageEvents}
                  onClose={closeThread}
                  onTaskChanged={() => {
                    void loadTasks();
                  }}
                  onNextRequest={
                    boardRequests().length > 0
                      ? () => {
                          setRequestNotice(null);
                          requestQueue.show();
                        }
                      : undefined
                  }
                  peopleEvents={props.peopleEvents}
                  onOpenAction={props.onOpenAction}
                />
              </div>
            )}
          </Show>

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
                <Show when={current().description}>
                  {(description) => <p class="board-view__info-description">{description()}</p>}
                </Show>
                <p class="board-view__info-line">
                  <Show when={!props.soloLocal}>{userName(current().owner)} · </Show>
                  {t("boards.created", { when: dateTimeLabel(current().created) })}
                </p>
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
                onClose={() => setSettingsOpen(false)}
              />
            )}
          </Show>

          <Show when={taskFormOpen() && board()}>
            {(shown) => (
              <TaskFormSheet
                mode="create"
                group={shown()}
                tasks={tasks()}
                titles={titles()}
                bots={props.bots}
                commands={props.commands}
                onClose={() => setTaskFormOpen(false)}
                onSaved={() => {
                  setTaskFormOpen(false);
                  void loadTasks();
                  void props.refreshBoards();
                }}
              />
            )}
          </Show>
        </section>
      )}
    </Show>
  );
}
