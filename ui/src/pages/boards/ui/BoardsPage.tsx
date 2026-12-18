import { createEffect, createMemo, createSignal, For, Show } from "solid-js";
import type {
  Account,
  AttentionEntry,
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
import type { ActionTarget } from "@/shared/lib/actionTarget";
import type { BoardFocusRequest } from "@/shared/lib/domain";
import { messageFor } from "@/shared/lib/errors";
import { dateTimeLabel, plainPreview } from "@/shared/lib/format";
import Badge from "@/shared/ui/Badge";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import EmptyState from "@/shared/ui/EmptyState";
import PageHeader from "@/shared/ui/PageHeader";
import SegmentedControl from "@/shared/ui/SegmentedControl";
import { LoadingState } from "@/shared/ui/Spinner";
import TaskList from "@/shared/ui/TaskList";
import type { BoardsStatus } from "../model/boards";
import BoardFormSheet from "./BoardFormSheet";
import BoardView from "./BoardView";
import "./BoardsPage.css";

export type BoardSection = "boards" | "all-tasks" | "board";

interface BoardsPageProps {
  section: () => BoardSection | null;
  // Whether this is a one-person Local Deployment, so the Board forms drop
  // their human sharing controls. Absent keeps the full collaboration form.
  soloLocal?: () => boolean;
  // Whether the Space serves public Pages, so a Page viewer may offer an
  // owner a public read-only link. Absent reads as no.
  publicPagesEnabled?: () => boolean;
  // The Board an open Board view shows, and where a Search result lands.
  boardId: () => string | null;
  // The Board Task whose Thread is open, as a route step.
  boardTask: string | null;
  onOpenBoardTask: (task: string, replace?: boolean) => void;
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
  attention: () => AttentionEntry[];
  approvalDecisions: () => Record<string, { decided: boolean; lasting?: boolean }>;
  vaultEntries: () => VaultEntry[];
  // Re-reads the User's Vault after a Board Credential Card saves or grants.
  onVaultChanged: () => void;
  // Opens the Bot's own Chat, where a Control request's Screen is shown.
  onOpenBotChat: (bot: string) => void;
  // Opens Settings → Approvals from a waiting Approval Card.
  onOpenApprovalsSettings?: () => void;
  groups: () => Group[];
  notificationMuted: (scope: NotificationScope) => boolean;
  notificationBusy: (scope: NotificationScope) => boolean;
  onNotificationMute: (scope: NotificationScope, muted: boolean) => Promise<boolean>;
  onNavigate: (next: "chats" | "boards" | "all-tasks") => void;
  onOpenBoard: (board: string) => void;
  onCloseBoard: () => void;
  onOpenTask: (task: TaskView) => void;
  // Moves when the record reports an invitation or member change.
  peopleEvents?: () => number;
  // Opens an action Card's target.
  onOpenAction?: (target: ActionTarget) => Promise<string | null> | string | null;
  // Consumes a Board focus request once the open Board applied it.
  onClearBoardFocus?: () => void;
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
            soloLocal={props.soloLocal?.() === true}
            publicPagesEnabled={props.publicPagesEnabled?.() === true}
            boards={[...props.boards(), ...props.archivedBoards()]}
            users={props.users()}
            bots={props.bots()}
            computers={props.computers()}
            credentials={props.credentials()}
            attention={props.attention()}
            approvalDecisions={props.approvalDecisions}
            vaultEntries={props.vaultEntries()}
            onVaultChanged={props.onVaultChanged}
            onOpenBotChat={props.onOpenBotChat}
            onOpenApprovalsSettings={props.onOpenApprovalsSettings}
            commands={props.commands}
            events={props.events}
            openings={props.openings()}
            pageEvents={props.pageEvents()}
            notificationMuted={props.notificationMuted}
            notificationBusy={props.notificationBusy}
            onNotificationMute={props.onNotificationMute}
            refreshBoards={props.refreshBoards}
            onBack={props.onCloseBoard}
            peopleEvents={props.peopleEvents?.() ?? 0}
            onOpenAction={props.onOpenAction}
            onClearBoardFocus={props.onClearBoardFocus}
          />
        )}
      </Show>
      <Show when={props.section() === "boards"}>
        <BoardsIndex
          account={props.account()}
          soloLocal={props.soloLocal?.() === true}
          commands={props.commands}
          boards={props.boards()}
          archivedBoards={props.archivedBoards()}
          status={props.boardsStatus()}
          error={props.boardsError()}
          refresh={props.refreshBoards}
          users={props.users()}
          bots={props.bots()}
          computers={props.computers()}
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
  soloLocal?: boolean;
  commands: Commands;
  boards: Board[];
  archivedBoards: Board[];
  status: BoardsStatus;
  error: string | null;
  refresh: () => Promise<boolean>;
  users: User[];
  bots: Bot[];
  computers: Computer[];
  onNavigate: (next: "chats" | "boards" | "all-tasks") => void;
  onOpenBoard: (board: string) => void;
}) {
  const [showArchived, setShowArchived] = createSignal(false);
  const [creating, setCreating] = createSignal(false);
  const list = () => (showArchived() ? props.archivedBoards : props.boards);
  const ownerName = (id: string) =>
    props.users.find((known) => known.id === id)?.display_name ?? id;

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
          <Button variant="primary" onClick={() => setCreating(true)}>
            {t("boards.new")}
          </Button>
        }
      />
      <div class="boards-page__body">
        {/* Two lists of the same Boards page, not two panels: this is a peer
            choice, so it wears the segmented choice's own semantics. */}
        <SegmentedControl<"active" | "archived">
          class="boards-page__views"
          label={t("boards.title")}
          value={showArchived() ? "archived" : "active"}
          items={[
            { value: "active", label: t("boards.active"), count: props.boards.length },
            { value: "archived", label: t("boards.archived"), count: props.archivedBoards.length },
          ]}
          onChange={(view) => setShowArchived(view === "archived")}
        />
        <Show when={props.error}>
          {(said) => (
            <Banner
              tone="error"
              class="boards-page__empty"
              action={
                <Button variant="quiet" onClick={() => void props.refresh()}>
                  {t("boards.retry")}
                </Button>
              }
            >
              {said()}
            </Banner>
          )}
        </Show>
        <Show when={!props.error && props.status === "loading" && list().length === 0}>
          <LoadingState class="boards-page__empty" label={t("common.loading")} />
        </Show>
        <Show when={!props.error && props.status !== "loading"}>
          <Show
            when={list().length > 0}
            fallback={
              <div class="boards-page__empty">
                <EmptyState
                  align="start"
                  title={
                    showArchived()
                      ? t("boards.empty.archived")
                      : props.boards.length === 0 && props.archivedBoards.length === 0
                        ? t("boards.empty")
                        : t("boards.empty.read")
                  }
                  description={showArchived() ? undefined : t("boards.empty.text")}
                  action={
                    <Show when={!showArchived()}>
                      <Button variant="primary" onClick={() => setCreating(true)}>
                        {t("boards.new")}
                      </Button>
                    </Show>
                  }
                />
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
                          <Badge>{t("boards.archived")}</Badge>
                        </Show>
                      </span>
                      <Show when={board.description}>
                        {(description) => (
                          <span class="boards-page__row-description">{description()}</span>
                        )}
                      </Show>
                      <span class="boards-page__row-meta">
                        <Show when={!props.soloLocal}>
                          {t("boards.owner")}: {ownerName(board.owner)}
                          <span aria-hidden="true"> · </span>
                        </Show>
                        {t("boards.created", { when: dateTimeLabel(board.created) })}
                      </span>
                      <Show when={board.tags.length > 0}>
                        <span class="boards-page__row-tags">
                          <For each={board.tags}>{(tag) => <Badge>{tag}</Badge>}</For>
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
          soloLocal={props.soloLocal}
          bots={props.bots}
          users={props.users}
          computers={props.computers}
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
  // Moves when the record reports an invitation or member change.
  peopleEvents?: () => number;
  // Opens an action Card's target.
  onOpenAction?: (target: ActionTarget) => Promise<string | null> | string | null;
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
            <Banner
              tone="error"
              class="boards-page__empty"
              action={
                <Button variant="quiet" onClick={() => void load()}>
                  {t("boards.retry")}
                </Button>
              }
            >
              {said()}
            </Banner>
          )}
        </Show>
        <Show when={!error() && loading()}>
          <LoadingState class="boards-page__empty" label={t("common.loading")} />
        </Show>
        <Show when={!error() && !loading()}>
          <Show
            when={tasks().length > 0}
            fallback={
              <div class="boards-page__empty">
                <EmptyState
                  align="start"
                  title={t("all.empty")}
                  description={t("all.empty.text")}
                />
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
