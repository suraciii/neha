import { createEffect, createMemo, createSignal, For, Show } from "solid-js";
import type {
  Account,
  BoardView as Board,
  Bot,
  Commands,
  Computer,
  Group,
  NotificationScope,
  TaskView,
  ThreadSummary,
  User,
  VaultEntry,
  VaultRequest,
} from "@/shared/api";
import { t } from "@/shared/i18n";
import type { BoardFocusRequest } from "@/shared/lib/domain";
import { messageFor } from "@/shared/lib/errors";
import { dateTimeLabel, plainPreview } from "@/shared/lib/format";
import PageHeader from "@/shared/ui/PageHeader";
import TabBar from "@/shared/ui/TabBar";
import TaskList from "@/shared/ui/TaskList";
import type { BoardsStatus } from "../model/boards";
import BoardFormSheet from "./BoardFormSheet";
import BoardView from "./BoardView";
import "./BoardsPage.css";

export type BoardSection = "boards" | "all-tasks" | "board";

interface BoardsPageProps {
  section: () => BoardSection | null;
  // The Board an open Board view shows, and where a Search result lands.
  boardId: () => string | null;
  // The Board Task whose Thread is open, as a route step.
  boardTask: string | null;
  onOpenBoardTask: (task: string) => void;
  onCloseBoardTask: () => void;
  focus: BoardFocusRequest | null;
  account: () => Account;
  commands: Commands;
  boards: () => Board[];
  archivedBoards: () => Board[];
  boardsStatus: () => BoardsStatus;
  boardsError: () => string | null;
  refreshBoards: () => Promise<boolean>;
  // Moves when a Task, Board, or Canvas event arrives.
  events: () => number;
  openings: () => number;
  pageEvents: () => number;
  users: () => User[];
  bots: () => Bot[];
  computers: () => Computer[];
  credentials: () => VaultRequest[];
  vaultEntries: () => VaultEntry[];
  // Re-reads the User's Vault after a Board Credential Card saves or grants.
  onVaultChanged: () => void;
  // Opens the Bot's own Chat, where a Control request's Screen is shown.
  onOpenBotChat: (bot: string) => void;
  groups: () => Group[];
  notificationMuted: (scope: NotificationScope) => boolean;
  notificationBusy: (scope: NotificationScope) => boolean;
  onNotificationMute: (scope: NotificationScope, muted: boolean) => Promise<boolean>;
  onNavigate: (next: "chats" | "boards" | "all-tasks") => void;
  onOpenBoard: (board: string) => void;
  onCloseBoard: () => void;
  onOpenTask: (task: TaskView) => void;
}

// The Boards surface: the readable Boards and the Tasks they hold, plus the
// All Tasks read across Groups and Boards. An open Board is a container of its
// own, so this page hands it to BoardView with the Board's identifier.
export default function BoardsPage(props: BoardsPageProps) {
  return (
    <>
      <Show when={props.section() === "board" && props.boardId()}>
        {(board) => (
          <BoardView
            boardId={board()}
            taskId={props.boardTask}
            onOpenTask={props.onOpenBoardTask}
            onCloseTask={props.onCloseBoardTask}
            focus={props.focus}
            account={props.account()}
            boards={[...props.boards(), ...props.archivedBoards()]}
            users={props.users()}
            bots={props.bots()}
            computers={props.computers()}
            credentials={props.credentials()}
            vaultEntries={props.vaultEntries()}
            onVaultChanged={props.onVaultChanged}
            onOpenBotChat={props.onOpenBotChat}
            commands={props.commands}
            events={props.events}
            openings={props.openings()}
            pageEvents={props.pageEvents()}
            notificationMuted={props.notificationMuted}
            notificationBusy={props.notificationBusy}
            onNotificationMute={props.onNotificationMute}
            refreshBoards={props.refreshBoards}
            onBack={props.onCloseBoard}
          />
        )}
      </Show>
      <Show when={props.section() === "boards"}>
        <BoardsIndex
          account={props.account()}
          commands={props.commands}
          boards={props.boards()}
          archivedBoards={props.archivedBoards()}
          status={props.boardsStatus()}
          error={props.boardsError()}
          refresh={props.refreshBoards}
          users={props.users()}
          bots={props.bots()}
          onNavigate={props.onNavigate}
          onOpenBoard={props.onOpenBoard}
        />
      </Show>
      <Show when={props.section() === "all-tasks"}>
        <AllTasks
          commands={props.commands}
          boards={() => [...props.boards(), ...props.archivedBoards()]}
          groups={props.groups()}
          events={props.events()}
          openings={props.openings()}
          users={props.users()}
          bots={props.bots()}
          onNavigate={props.onNavigate}
          onOpenTask={props.onOpenTask}
        />
      </Show>
    </>
  );
}

function BoardsIndex(props: {
  account: Account;
  commands: Commands;
  boards: Board[];
  archivedBoards: Board[];
  status: BoardsStatus;
  error: string | null;
  refresh: () => Promise<boolean>;
  users: User[];
  bots: Bot[];
  onNavigate: (next: "chats" | "boards" | "all-tasks") => void;
  onOpenBoard: (board: string) => void;
}) {
  const [showArchived, setShowArchived] = createSignal(false);
  const [creating, setCreating] = createSignal(false);
  let viewsElement: HTMLDivElement | undefined;
  const list = () => (showArchived() ? props.archivedBoards : props.boards);
  const ownerName = (id: string) =>
    props.users.find((known) => known.id === id)?.display_name ?? id;

  function selectView(archived: boolean, focus = false): void {
    setShowArchived(archived);
    if (focus) {
      queueMicrotask(() => {
        viewsElement
          ?.querySelector<HTMLButtonElement>(
            archived ? "#boards-view-archived" : "#boards-view-active",
          )
          ?.focus();
      });
    }
  }

  function onViewsKeyDown(event: KeyboardEvent): void {
    let next: boolean | null = null;
    if (event.key === "ArrowRight" || event.key === "ArrowLeft") next = !showArchived();
    else if (event.key === "Home") next = false;
    else if (event.key === "End") next = true;
    if (next === null) return;
    event.preventDefault();
    selectView(next, true);
  }

  async function created(board: string) {
    setCreating(false);
    await props.refresh();
    props.onOpenBoard(board);
  }

  return (
    <section class="boards-page" aria-label={t("boards.title")}>
      <PageHeader
        title={t("boards.title")}
        measure="wide"
        backLabel={t("chat.back")}
        onBack={() => props.onNavigate("chats")}
        actions={
          <button class="btn btn--primary" type="button" onClick={() => setCreating(true)}>
            {t("boards.new")}
          </button>
        }
      />
      <div class="boards-page__body">
        <TabBar
          ref={(element) => {
            viewsElement = element;
          }}
          class="boards-page__views"
          label={t("boards.title")}
          onKeyDown={onViewsKeyDown}
        >
          <button
            id="boards-view-active"
            class="tab-pill"
            type="button"
            role="tab"
            aria-selected={!showArchived() ? "true" : "false"}
            tabindex={!showArchived() ? 0 : -1}
            onClick={() => selectView(false)}
          >
            {t("boards.active")}
            <span class="chip__count">{props.boards.length}</span>
          </button>
          <button
            id="boards-view-archived"
            class="tab-pill"
            type="button"
            role="tab"
            aria-selected={showArchived() ? "true" : "false"}
            tabindex={showArchived() ? 0 : -1}
            onClick={() => selectView(true)}
          >
            {t("boards.archived")}
            <span class="chip__count">{props.archivedBoards.length}</span>
          </button>
        </TabBar>
        <Show when={props.error}>
          {(said) => (
            <div class="boards-page__empty" role="alert">
              <p>{said()}</p>
              <button class="btn btn--quiet" type="button" onClick={() => void props.refresh()}>
                {t("boards.retry")}
              </button>
            </div>
          )}
        </Show>
        <Show when={!props.error && props.status === "loading" && list().length === 0}>
          <p class="boards-page__empty" role="status">
            {t("common.loading")}
          </p>
        </Show>
        <Show when={!props.error && props.status !== "loading"}>
          <Show
            when={list().length > 0}
            fallback={
              <div class="boards-page__empty">
                <h2>
                  {showArchived()
                    ? t("boards.empty.archived")
                    : props.boards.length === 0 && props.archivedBoards.length === 0
                      ? t("boards.empty")
                      : t("boards.empty.read")}
                </h2>
                <Show when={!showArchived()}>
                  <p>{t("boards.empty.text")}</p>
                  <button class="btn btn--primary" type="button" onClick={() => setCreating(true)}>
                    {t("boards.new")}
                  </button>
                </Show>
              </div>
            }
          >
            <ul class="boards-page__list">
              <For each={list()}>
                {(board) => (
                  <li>
                    <button
                      class="boards-page__row"
                      type="button"
                      aria-label={t("boards.open", { name: board.name })}
                      onClick={() => props.onOpenBoard(board.board)}
                    >
                      <span class="boards-page__row-head">
                        <span class="boards-page__row-name">{board.name}</span>
                        <Show when={board.archived}>
                          <span class="badge">{t("boards.archived")}</span>
                        </Show>
                      </span>
                      <Show when={board.description}>
                        {(description) => (
                          <span class="boards-page__row-description">{description()}</span>
                        )}
                      </Show>
                      <span class="boards-page__row-meta">
                        {t("boards.owner")}: {ownerName(board.owner)}
                        <span aria-hidden="true"> · </span>
                        {t("boards.created", { when: dateTimeLabel(board.created) })}
                      </span>
                      <Show when={board.tags.length > 0}>
                        <span class="boards-page__row-tags">
                          <For each={board.tags}>{(tag) => <span class="badge">{tag}</span>}</For>
                        </span>
                      </Show>
                    </button>
                  </li>
                )}
              </For>
            </ul>
          </Show>
        </Show>
      </div>
      <Show when={creating()}>
        <BoardFormSheet
          account={props.account}
          bots={props.bots}
          users={props.users}
          commands={props.commands}
          onClose={() => setCreating(false)}
          onCreated={(board) => void created(board)}
        />
      </Show>
    </section>
  );
}

function AllTasks(props: {
  commands: Commands;
  boards: () => Board[];
  groups: Group[];
  events: number;
  openings: number;
  users: User[];
  bots: Bot[];
  onNavigate: (next: "chats" | "boards" | "all-tasks") => void;
  onOpenTask: (task: TaskView) => void;
}) {
  const [tasks, setTasks] = createSignal<TaskView[]>([]);
  const [titles, setTitles] = createSignal<Record<string, string>>({});
  const [loading, setLoading] = createSignal(true);
  const [error, setError] = createSignal<string | null>(null);
  let generation = 0;

  const containerNames = createMemo(() =>
    Object.fromEntries([
      ...props.groups.map((group) => [group.id, group.name] as const),
      ...props.boards().map((board) => [board.board, board.name] as const),
    ]),
  );

  async function load(): Promise<void> {
    const current = ++generation;
    try {
      const answer = await props.commands.command("task_list", {});
      if (current !== generation) return;
      const rows = Array.isArray(answer) ? answer : [];
      setTasks(rows);
      setError(null);
      const containers = [...new Set(rows.map((task) => task.group))];
      const answers = await Promise.all(
        containers.map(async (container) => {
          try {
            const summaries = await props.commands.command("group_threads_list", {
              group: container,
            });
            return summaries.map(
              (summary: ThreadSummary) =>
                [summary.thread.id, plainPreview(summary.thread.preview)] as const,
            );
          } catch {
            return [] as readonly (readonly [string, string])[];
          }
        }),
      );
      if (current !== generation) return;
      setTitles(Object.fromEntries(answers.flat()));
    } catch (reason) {
      if (current !== generation) return;
      setError(messageFor(reason));
    } finally {
      if (current === generation) setLoading(false);
    }
  }

  createEffect(
    () => [props.events, props.openings] as const,
    ([, openings], previous) => {
      if (previous === undefined || previous[1] !== openings) setLoading(true);
      void load();
    },
  );

  return (
    <section class="boards-page" aria-label={t("all.title")}>
      <PageHeader
        title={t("all.title")}
        measure="wide"
        backLabel={t("chat.back")}
        onBack={() => props.onNavigate("chats")}
      />
      <div class="boards-page__body">
        <Show when={error()}>
          {(said) => (
            <div class="boards-page__empty" role="alert">
              <p>{said()}</p>
              <button class="btn btn--quiet" type="button" onClick={() => void load()}>
                {t("boards.retry")}
              </button>
            </div>
          )}
        </Show>
        <Show when={!error() && loading()}>
          <p class="boards-page__empty" role="status">
            {t("common.loading")}
          </p>
        </Show>
        <Show when={!error() && !loading()}>
          <Show
            when={tasks().length > 0}
            fallback={
              <div class="boards-page__empty">
                <h2>{t("all.empty")}</h2>
                <p>{t("all.empty.text")}</p>
              </div>
            }
          >
            <TaskList
              tasks={tasks()}
              titles={titles()}
              groupNames={containerNames()}
              users={props.users}
              bots={props.bots}
              onOpen={props.onOpenTask}
            />
          </Show>
        </Show>
      </div>
    </section>
  );
}
