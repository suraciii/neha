import { createSignal, For, Show } from "solid-js";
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
  User,
} from "@/shared/api";
import { t } from "@/shared/i18n";
import type { BoardFocusRequest, TaskOpenOptions } from "@/shared/lib/domain";
import { dateTimeLabel } from "@/shared/lib/format";
import Badge from "@/shared/ui/Badge";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import EmptyState from "@/shared/ui/EmptyState";
import PageHeader from "@/shared/ui/PageHeader";
import SegmentedControl from "@/shared/ui/SegmentedControl";
import { LoadingState } from "@/shared/ui/Spinner";
import type { TaskFormResult } from "@/widgets/task-form-sheet";
import type { BoardsStatus } from "../model/boards";
import AllTasksView from "./AllTasksView";
import BoardFormSheet from "./BoardFormSheet";
import BoardView, { type BoardTaskReveal } from "./BoardView";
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
  // Where a Search result lands inside the open Board, once.
  focus: BoardFocusRequest | null;
  // A Task to locate and focus in the open Board after a Task card's explicit
  // source jump closed.
  reveal?: BoardTaskReveal | null;
  onClearBoardReveal?: () => void;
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
  // The caller's answerable requests across readable Boards.
  attention: () => AttentionEntry[];
  groups: () => Group[];
  notificationMuted: (scope: NotificationScope) => boolean;
  notificationBusy: (scope: NotificationScope) => boolean;
  onNotificationMute: (scope: NotificationScope, muted: boolean) => Promise<boolean>;
  onNavigate: (next: "chats" | "boards" | "all-tasks") => void;
  onOpenBoard: (board: string) => void;
  onCloseBoard: () => void;
  // Opens one Task's card above whichever list holds it, without changing the
  // view or the active conversation.
  onOpenTask: (task: TaskView, options?: TaskOpenOptions, source?: Board | string | null) => void;
  // A Task created from the All Tasks view: reread the shell's own Task counts.
  onTaskCreated?: (result: TaskFormResult) => void;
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
            focus={props.focus}
            reveal={props.reveal ?? null}
            onClearBoardReveal={props.onClearBoardReveal}
            account={props.account()}
            soloLocal={props.soloLocal?.() === true}
            publicPagesEnabled={props.publicPagesEnabled?.() === true}
            boards={[...props.boards(), ...props.archivedBoards()]}
            groups={props.groups()}
            users={props.users()}
            bots={props.bots()}
            computers={props.computers()}
            attention={props.attention()}
            commands={props.commands}
            events={props.events}
            openings={props.openings()}
            pageEvents={props.pageEvents()}
            notificationMuted={props.notificationMuted}
            notificationBusy={props.notificationBusy}
            onNotificationMute={props.onNotificationMute}
            refreshBoards={props.refreshBoards}
            onBack={props.onCloseBoard}
            onNavigate={props.onNavigate}
            onOpenBoard={props.onOpenBoard}
            onOpenTask={(task, options, source) =>
              props.onOpenTask(task, options, source ?? props.boardId())
            }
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
        <AllTasksView
          account={props.account()}
          boards={props.boards()}
          archivedBoards={props.archivedBoards()}
          groups={props.groups()}
          users={props.users()}
          bots={props.bots()}
          commands={props.commands}
          attention={props.attention}
          events={props.events}
          openings={props.openings}
          onOpenTask={props.onOpenTask}
          onOpenBoard={props.onOpenBoard}
          onManageBoards={() => props.onNavigate("boards")}
          onBack={() => props.onNavigate("chats")}
          onTaskCreated={props.onTaskCreated}
          soloLocal={props.soloLocal?.()}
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
