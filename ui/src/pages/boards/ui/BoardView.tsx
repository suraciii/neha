import { createEffect, createMemo, createSignal, For, onCleanup, Show } from "solid-js";
import type {
  Account,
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
import { t } from "@/shared/i18n";
import {
  type BoardFocusRequest,
  canManageBoard,
  canPostBoard,
  taskTitle,
} from "@/shared/lib/domain";
import { dateTimeLabel, plainPreview } from "@/shared/lib/format";
import { createNarrowViewport } from "@/shared/lib/viewport";
import ActionMenu, { type ActionMenuItem } from "@/shared/ui/ActionMenu";
import IconButton from "@/shared/ui/IconButton";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import PageHeader from "@/shared/ui/PageHeader";
import TabBar from "@/shared/ui/TabBar";
import TaskFormSheet from "@/shared/ui/TaskFormSheet";
import TaskList from "@/shared/ui/TaskList";
import { boardCommandError } from "../model/errors";
import BoardCanvas from "./BoardCanvas";
import BoardOutputs from "./BoardOutputs";
import BoardSettingsSheet from "./BoardSettingsSheet";
import BoardThread from "./BoardThread";
import "./BoardsPage.css";

type BoardTab = "tasks" | "canvas" | "outputs";

const BOARD_TABS: BoardTab[] = ["tasks", "canvas", "outputs"];

interface BoardViewProps {
  boardId: string;
  // The Task whose Thread is open, owned by the route so phone Back closes it.
  taskId: string | null;
  onOpenTask: (task: string) => void;
  onCloseTask: () => void;
  // Where a Search result lands inside this Board, once.
  focus: BoardFocusRequest | null;
  account: Account;
  // Every readable Board, so a Page in Outputs names its Board.
  boards: Board[];
  users: User[];
  bots: Bot[];
  computers: Computer[];
  // Every credential request the page knows; the Board's own are shown here.
  credentials: VaultRequest[];
  vaultEntries: VaultEntry[];
  // Re-reads the User's Vault after a Board Credential Card answers.
  onVaultChanged: () => void;
  // Opens the Bot's own Chat, where a Control request's Screen is shown.
  onOpenBotChat: (bot: string) => void;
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
}

// One standalone Board: its Tasks, Canvas, and Outputs. The Board is a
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
  const [tab, setTab] = createSignal<BoardTab>("tasks");
  const [threadSnapshot, setThreadSnapshot] = createSignal<TaskView | null>(null);
  const [taskFormOpen, setTaskFormOpen] = createSignal(false);
  const [settingsOpen, setSettingsOpen] = createSignal(false);
  // The File or Canvas document a Search result landed on.
  const [outputFocus, setOutputFocus] = createSignal<string | null>(null);
  const [canvasFocus, setCanvasFocus] = createSignal<{
    doc: string;
    request: number;
  } | null>(null);
  // The selected Canvas document lives above the Canvas tab, so switching to
  // Tasks and back keeps the reader's document.
  const [canvasDoc, setCanvasDoc] = createSignal<string | null>(null);
  // Every selection change (Some→None, None→Some, Some(a)→Some(b)) and every
  // new Search focus advances this epoch. A Canvas write that started under an
  // older epoch is stale, whatever its target says.
  const [canvasEpoch, setCanvasEpoch] = createSignal(0);
  const chooseCanvasDoc = (doc: string | null): void => {
    if (doc === canvasDoc()) return;
    setCanvasDoc(doc);
    setCanvasEpoch((epoch) => epoch + 1);
  };
  const bumpCanvasEpoch = (): void => {
    setCanvasEpoch((epoch) => epoch + 1);
  };
  // A Search target that matched no document leaves the Canvas at its root;
  // that state lives here too, so a tab round trip does not select document 1.
  const [canvasFocusMissed, setCanvasFocusMissed] = createSignal(false);
  let appliedFocus = 0;
  const [archiveArmed, setArchiveArmed] = createSignal(false);
  const [deleteArmed, setDeleteArmed] = createSignal(false);
  const [actionBusy, setActionBusy] = createSignal(false);
  const [actionError, setActionError] = createSignal<string | null>(null);
  const narrow = createNarrowViewport();
  let boardGeneration = 0;
  let taskGeneration = 0;
  let tabsElement: HTMLDivElement | undefined;
  let moreTrigger: HTMLButtonElement | undefined;
  let archiveTrigger: HTMLButtonElement | undefined;
  let deleteTrigger: HTMLButtonElement | undefined;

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
  const userName = (id: string) => props.users.find((known) => known.id === id)?.display_name ?? id;

  async function loadBoard(): Promise<void> {
    const current = ++boardGeneration;
    try {
      const answer = await props.commands.command("board_show", { board: props.boardId });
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

  async function loadTasks(): Promise<void> {
    const current = ++taskGeneration;
    try {
      const answer = await props.commands.command("task_list", { board: props.boardId });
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
    try {
      const rows = await props.commands.command("group_threads_list", { group: props.boardId });
      setTitles(
        Object.fromEntries(
          rows.map(
            (summary: ThreadSummary) =>
              [summary.thread.id, plainPreview(summary.thread.preview)] as const,
          ),
        ),
      );
    } catch {
      // A Thread preview is decoration: the Task keeps its own id when the
      // summaries cannot be read.
    }
  }

  async function loadFiles(): Promise<void> {
    try {
      const rows = await props.commands.command("file_list", { chat: props.boardId });
      setFiles(Object.fromEntries(rows.map((file) => [file.id, file])));
    } catch {
      // A Thread still shows its File rows by id when the names are unavailable.
    }
  }

  // Opens the place a Search result named: a File in Outputs, a Task by id, or
  // the Task whose Thread carries a searched Message. A Message may be a reply,
  // so the Board's messages name its Thread when the Task list alone cannot.
  function applyFocus(rows: TaskView[]): void {
    const focus = props.focus;
    if (focus === null || focus.request === appliedFocus) return;
    appliedFocus = focus.request;

    // Reveal on a later task, not inside the effect that read the Task list.
    // The components this opens (a Thread, Outputs) then own their own data
    // reads; mounting them inside a computation would block their writes.
    window.setTimeout(() => {
      if (props.focus?.request !== focus.request) return;
      if (focus.tab !== undefined) setTab(focus.tab);
      if (focus.file !== null && focus.file !== undefined) {
        setTab("outputs");
        setOutputFocus(focus.file);
      }
      if (focus.doc !== null && focus.doc !== undefined) {
        setTab("canvas");
        // A new Search focus is a selection intent even when it misses and the
        // document stays null.
        bumpCanvasEpoch();
        setCanvasFocus({ doc: focus.doc, request: focus.request });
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
          const messages = await props.commands.command("conversation_read", {
            conversation: props.boardId,
          });
          if (props.focus?.request !== focus.request) return;
          const found = messages.find((known) => known.id === message);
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
    () => [props.boardId, props.events(), props.openings] as const,
    ([id], previous) => {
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
        setActionError(null);
        setSettingsOpen(false);
        setArchiveArmed(false);
        setDeleteArmed(false);
        setTaskFormOpen(false);
        setActionBusy(false);
        setOutputFocus(null);
        setCanvasFocus(null);
        setCanvasDoc(null);
        setCanvasFocusMissed(false);
        bumpCanvasEpoch();
        appliedFocus = 0;
      }
      void loadBoard();
      void loadTasks();
    },
  );

  onCleanup(() => {
    boardGeneration += 1;
    taskGeneration += 1;
  });

  function openThread(task: TaskView) {
    setThreadSnapshot(task);
    props.onOpenTask(task.task);
  }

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

  function overflowItems(): ActionMenuItem[] {
    const items: ActionMenuItem[] = [
      {
        label: muted() ? t("boards.unmute") : t("boards.mute"),
        icon: "bell",
        disabled: props.notificationBusy(muteScope()),
        onSelect: () => void toggleMute(),
      },
    ];
    if (manage()) {
      items.push({
        label: t("boards.share"),
        onSelect: () => setSettingsOpen(true),
      });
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

  function selectTab(next: BoardTab, focus = false): void {
    setTab(next);
    props.onCloseTask();
    if (focus) {
      queueMicrotask(() => {
        tabsElement?.querySelector<HTMLButtonElement>(`#board-tab-${next}`)?.focus();
      });
    }
  }

  function onTabKeyDown(event: KeyboardEvent): void {
    const current = BOARD_TABS.indexOf(tab());
    if (current === -1) return;
    let next: BoardTab | null = null;
    if (event.key === "ArrowRight") next = BOARD_TABS[(current + 1) % BOARD_TABS.length]!;
    else if (event.key === "ArrowLeft")
      next = BOARD_TABS[(current - 1 + BOARD_TABS.length) % BOARD_TABS.length]!;
    else if (event.key === "Home") next = BOARD_TABS[0]!;
    else if (event.key === "End") next = BOARD_TABS[BOARD_TABS.length - 1]!;
    if (next === null) return;
    event.preventDefault();
    selectTab(next, true);
  }

  function tabButton(next: BoardTab, label: string) {
    const active = () => tab() === next;
    return (
      <button
        id={`board-tab-${next}`}
        class="tab-pill"
        type="button"
        role="tab"
        aria-selected={active() ? "true" : "false"}
        aria-controls={`board-panel-${next}`}
        tabindex={active() ? 0 : -1}
        onClick={() => selectTab(next)}
      >
        {label}
      </button>
    );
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
                <h2>{error() ?? t("boards.error.notFound")}</h2>
                <div class="board-view__recover">
                  <button class="btn btn--primary" type="button" onClick={() => void retry()}>
                    {t("boards.retry")}
                  </button>
                  <button class="btn btn--quiet" type="button" onClick={props.onBack}>
                    {t("boards.back")}
                  </button>
                </div>
              </div>
            }
          >
            <p class="boards-page__empty" role="status">
              {t("common.loading")}
            </p>
          </Show>
        </section>
      }
    >
      {(current) => (
        <section class="boards-page board-view" aria-label={current().name}>
          <PageHeader
            class="board-view__head"
            title={current().name}
            measure="wide"
            backLabel={t("boards.back")}
            onBack={props.onBack}
            actions={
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
                  <IconButton
                    icon="bell"
                    label={muted() ? t("boards.unmute") : t("boards.mute")}
                    ariaPressed={muted()}
                    disabled={props.notificationBusy(muteScope())}
                    onClick={() => void toggleMute()}
                  />
                  <Show when={manage()}>
                    <button
                      class="btn btn--quiet"
                      type="button"
                      onClick={() => setSettingsOpen(true)}
                    >
                      {t("boards.share")}
                    </button>
                  </Show>
                  <Show when={manage() && !archived()}>
                    <button
                      ref={archiveTrigger}
                      class="btn btn--quiet"
                      type="button"
                      disabled={actionBusy()}
                      onClick={armArchive}
                    >
                      {t("boards.archive")}
                    </button>
                  </Show>
                  <Show when={manage() && archived()}>
                    <button
                      class="btn btn--quiet"
                      type="button"
                      disabled={actionBusy()}
                      onClick={() => void restore()}
                    >
                      {t("boards.restore")}
                    </button>
                  </Show>
                  <Show when={owner()}>
                    <button
                      ref={deleteTrigger}
                      class="btn btn--quiet"
                      type="button"
                      disabled={actionBusy()}
                      onClick={armDelete}
                    >
                      {t("boards.delete")}
                    </button>
                  </Show>
                </div>
              </Show>
            }
          />

          <div class="board-view__meta">
            <div class="board-view__meta-inner">
              <span class="board-view__sub">
                {`${userName(current().owner)} · ${t("boards.created", {
                  when: dateTimeLabel(current().created),
                })}`}
              </span>
              <Show when={archived() || current().tags.length > 0}>
                <span class="board-view__tags">
                  <Show when={archived()}>
                    <span class="badge board-view__archived">{t("boards.archived")}</span>
                  </Show>
                  <For each={current().tags}>{(tag) => <span class="badge">{tag}</span>}</For>
                </span>
              </Show>
            </div>
          </div>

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
                fallback={() => (narrow() ? moreTrigger : archiveTrigger)}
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
                fallback={() => (narrow() ? moreTrigger : deleteTrigger)}
                onArm={armDelete}
                onCancel={() => setDeleteArmed(false)}
                onConfirm={remove}
              />
            </Show>
          </div>

          <Show when={archived()}>
            <p class="board-view__note" role="status">
              {t("boards.readOnly")} {t("boards.archivedHint")}
            </p>
          </Show>
          <Show when={actionError() ?? muteError()}>
            {(said) => (
              <p class="board-view__banner banner banner--error" role="alert">
                {said()}
              </p>
            )}
          </Show>

          <Show when={openTask()}>
            {(task) => (
              <div class="board-view__body">
                <BoardThread
                  board={current()}
                  boards={props.boards}
                  task={task()}
                  title={taskTitle(task(), titles())}
                  account={props.account}
                  users={props.users}
                  bots={props.bots}
                  computers={props.computers}
                  credentials={props.credentials}
                  vaultEntries={props.vaultEntries}
                  onVaultChanged={props.onVaultChanged}
                  onOpenBotChat={props.onOpenBotChat}
                  files={files()}
                  tasks={tasks()}
                  titles={titles()}
                  commands={props.commands}
                  events={props.events}
                  pageEvents={props.pageEvents}
                  onClose={props.onCloseTask}
                  onTaskChanged={() => {
                    void loadTasks();
                  }}
                />
              </div>
            )}
          </Show>

          <Show when={openTask() === null}>
            <TabBar
              ref={(element) => {
                tabsElement = element;
              }}
              class="board-view__tabs"
              label={t("boards.title")}
              onKeyDown={onTabKeyDown}
            >
              {tabButton("tasks", t("boards.tab.tasks"))}
              {tabButton("canvas", t("boards.tab.canvas"))}
              {tabButton("outputs", t("boards.tab.outputs"))}
            </TabBar>
            <div
              class="board-view__body"
              id={`board-panel-${tab()}`}
              role="tabpanel"
              aria-labelledby={`board-tab-${tab()}`}
            >
              <Show when={tab() === "tasks"}>
                <Show when={tasksError()}>
                  {(said) => (
                    <div class="boards-page__empty">
                      <p role="alert">{said()}</p>
                      <button class="btn btn--quiet" type="button" onClick={() => void loadTasks()}>
                        {t("boards.retry")}
                      </button>
                    </div>
                  )}
                </Show>
                <Show when={!tasksError() && tasksLoading()}>
                  <p class="boards-page__empty" role="status">
                    {t("common.loading")}
                  </p>
                </Show>
                <Show when={!tasksError() && !tasksLoading()}>
                  <div class="board-view__tasks-head">
                    <h2 class="board-view__section-title">{t("boards.tab.tasks")}</h2>
                    <Show when={post() && !archived()}>
                      <button
                        class="btn btn--primary"
                        type="button"
                        onClick={() => setTaskFormOpen(true)}
                      >
                        {t("boards.newTask")}
                      </button>
                    </Show>
                  </div>
                  <Show
                    when={tasks().length > 0}
                    fallback={
                      <div class="boards-page__empty">
                        <h2>{t("boards.tasksEmpty")}</h2>
                        <p>{archived() ? t("boards.readOnly") : t("boards.tasksEmpty.text")}</p>
                        <Show when={post() && !archived()}>
                          <button
                            class="btn btn--primary"
                            type="button"
                            onClick={() => setTaskFormOpen(true)}
                          >
                            {t("boards.newTask")}
                          </button>
                        </Show>
                      </div>
                    }
                  >
                    <TaskList
                      tasks={tasks()}
                      titles={titles()}
                      users={props.users}
                      bots={props.bots}
                      onOpen={openThread}
                    />
                  </Show>
                </Show>
              </Show>
              <Show when={tab() === "canvas"}>
                <BoardCanvas
                  board={current()}
                  focusDoc={canvasFocus()?.doc ?? null}
                  focusRequest={canvasFocus()?.request ?? null}
                  onFocusConsumed={() => setCanvasFocus(null)}
                  selectedDoc={canvasDoc()}
                  selectionEpoch={canvasEpoch()}
                  onSelectDoc={chooseCanvasDoc}
                  focusMissed={canvasFocusMissed()}
                  onFocusMissed={setCanvasFocusMissed}
                  account={props.account}
                  users={props.users}
                  bots={props.bots}
                  commands={props.commands}
                  events={props.events()}
                />
              </Show>
              <Show when={tab() === "outputs"}>
                <BoardOutputs
                  board={current()}
                  boards={props.boards}
                  account={props.account}
                  users={props.users}
                  commands={props.commands}
                  events={props.events}
                  pageEvents={props.pageEvents}
                  focusFile={outputFocus()}
                />
              </Show>
            </div>
          </Show>

          <Show when={settingsOpen() && board()}>
            {(shown) => (
              <BoardSettingsSheet
                board={shown}
                account={props.account}
                users={props.users}
                bots={props.bots}
                commands={props.commands}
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
