import { createEffect, createSignal, For, Show } from "solid-js";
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
  UnreadThreadSummary,
  User,
} from "@/shared/api";
import { t } from "@/shared/i18n";
import type { BoardFocusRequest, TaskOpenOptions } from "@/shared/lib/domain";
import { dateTimeLabel } from "@/shared/lib/format";
import { isContextMenuKey, shouldYieldToNativeContextMenu } from "@/shared/lib/interaction";
import Badge from "@/shared/ui/Badge";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import EmptyState from "@/shared/ui/EmptyState";
import IconButton from "@/shared/ui/IconButton";
import { type MenuCloseReason, MenuItem, MenuPanel, MenuSeparator } from "@/shared/ui/Menu";
import PageHeader from "@/shared/ui/PageHeader";
import type { PopoverPoint } from "@/shared/ui/Popover";
import SegmentedControl from "@/shared/ui/SegmentedControl";
import { LoadingState } from "@/shared/ui/Spinner";
import type { TaskFormResult } from "@/widgets/task-form-sheet";
import type { BoardDetailCache } from "../model/boardDetailCache";
import { type BoardMenuAction, boardMenuItems } from "../model/boardMenu";
import type { BoardsStatus } from "../model/boards";
import AllTasksView from "./AllTasksView";
import BoardConfirmDialog from "./BoardConfirmDialog";
import BoardFormSheet from "./BoardFormSheet";
import BoardInfoDialog from "./BoardInfoDialog";
import BoardSettingsSheet from "./BoardSettingsSheet";
import BoardView, { type BoardTaskReveal } from "./BoardView";
import "./BoardsPage.css";

export type BoardSection = "boards" | "all-tasks" | "board";

interface BoardsPageProps {
  section: () => BoardSection | null;
  connectionUncertain?: () => boolean;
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
  // The Boards store's Board detail snapshots and Task seed for cold opens.
  detailCache?: BoardDetailCache;
  storeTasks?: () => TaskView[];
  storeTasksLoaded?: () => boolean;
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
  // Unread Task Threads by container id -> Thread root id.
  unreadThreads?: () => Record<string, Record<string, UnreadThreadSummary>>;
  groups: () => Group[];
  notificationMuted: (scope: NotificationScope) => boolean;
  notificationBusy: (scope: NotificationScope) => boolean;
  onNotificationMute: (scope: NotificationScope, muted: boolean) => Promise<boolean>;
  onNavigate: (next: "chats" | "boards" | "all-tasks" | "automations") => void;
  onOpenBoard: (board: string) => void;
  onCloseBoard: () => void;
  // Opens one Task's card above whichever list holds it, without changing the
  // view or the active conversation.
  onOpenTask: (task: TaskView, options?: TaskOpenOptions, source?: Board | string | null) => void;
  // A Task created from the All Tasks view: reread the shell's own Task counts.
  onTaskCreated?: (result: TaskFormResult) => void;
  // Consumes a Board focus request once the open Board applied it.
  onClearBoardFocus?: () => void;
  // Reads a Task's own Board or Group Thread from the All Tasks quick menu.
  onOpenSource?: (task: TaskView) => void;
  // The shell's Board lifecycle writes, so a successful row action refreshes
  // the lists, any open Board, and the shell's own navigation safely.
  onArchiveBoard: (board: Board) => Promise<string | null>;
  onRestoreBoard: (board: Board) => Promise<string | null>;
  onDeleteBoard: (board: Board) => Promise<string | null>;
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
            connectionUncertain={props.connectionUncertain?.() === true}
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
            unreadThreads={props.unreadThreads?.()[board()]}
            commands={props.commands}
            detailCache={props.detailCache}
            storeTasks={props.storeTasks}
            storeTasksLoaded={props.storeTasksLoaded}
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
          notificationMuted={props.notificationMuted}
          notificationBusy={props.notificationBusy}
          onNotificationMute={props.onNotificationMute}
          onArchiveBoard={props.onArchiveBoard}
          onRestoreBoard={props.onRestoreBoard}
          onDeleteBoard={props.onDeleteBoard}
        />
      </Show>
      <Show when={props.section() === "all-tasks"}>
        <AllTasksView
          account={props.account()}
          connectionUncertain={props.connectionUncertain?.() === true}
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
          onOpenSource={props.onOpenSource}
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
  onNavigate: (next: "chats" | "boards" | "all-tasks" | "automations") => void;
  onOpenBoard: (board: string) => void;
  notificationMuted: (scope: NotificationScope) => boolean;
  notificationBusy: (scope: NotificationScope) => boolean;
  onNotificationMute: (scope: NotificationScope, muted: boolean) => Promise<boolean>;
  onArchiveBoard: (board: Board) => Promise<string | null>;
  onRestoreBoard: (board: Board) => Promise<string | null>;
  onDeleteBoard: (board: Board) => Promise<string | null>;
}) {
  const [showArchived, setShowArchived] = createSignal(false);
  const [creating, setCreating] = createSignal(false);
  // One Board row menu at a time. Its actions open local surfaces for the
  // Boards page: the shared settings sheet, the read-only information dialog,
  // and one confirmation for Archive or Delete.
  const [menu, setMenu] = createSignal<{
    board: string;
    anchor: HTMLElement;
    point: PopoverPoint | null;
  } | null>(null);
  const [menuError, setMenuError] = createSignal<string | null>(null);
  const [restoring, setRestoring] = createSignal<string | null>(null);
  const [settings, setSettings] = createSignal<{
    board: string;
    tab: "settings" | "share";
  } | null>(null);
  const [infoId, setInfoId] = createSignal<string | null>(null);
  const [confirm, setConfirm] = createSignal<{
    board: Board;
    action: "archive" | "delete";
  } | null>(null);
  const list = () => (showArchived() ? props.archivedBoards : props.boards);
  const boardById = (id: string | null | undefined) =>
    id === null || id === undefined
      ? null
      : ([...props.boards, ...props.archivedBoards].find((known) => known.board === id) ?? null);
  const menuBoard = () => boardById(menu()?.board);
  let boardMenuPanel: HTMLDivElement | undefined;
  const ownerName = (id: string) =>
    props.users.find((known) => known.id === id)?.display_name ?? id;

  // A Board removed by another client while its row menu is open closes the
  // menu instead of leaving a dead anchor and stranded state.
  createEffect(
    () => menu() !== null && menuBoard() === null,
    (orphaned) => {
      if (orphaned) {
        setMenu(null);
        setMenuError(null);
      }
    },
  );

  // Keep the portaled menu's dataset aligned when switching between rows
  // without unmounting the panel.
  createEffect(
    () => menu()?.board ?? null,
    (boardId) => {
      if (!boardMenuPanel) return;
      if (boardId === null) {
        delete boardMenuPanel.dataset.boardMenu;
        delete boardMenuPanel.dataset.boardMenuPanel;
      } else {
        boardMenuPanel.dataset.boardMenu = boardId;
        boardMenuPanel.dataset.boardMenuPanel = boardId;
      }
    },
  );

  async function created(board: string) {
    setCreating(false);
    await props.refresh();
    props.onOpenBoard(board);
  }

  function openMenu(board: Board, anchor: HTMLElement, point: PopoverPoint | null) {
    setMenuError(null);
    setMenu({ board: board.board, anchor, point });
  }

  function closeMenu(returnFocus = true) {
    const current = menu();
    setMenu(null);
    setMenuError(null);
    if (current !== null && returnFocus && current.anchor.isConnected) {
      current.anchor.focus({ preventScroll: true });
    }
  }

  // A chosen item waits for its own action to close the menu, so a refused
  // Mute or Restore keeps its explanation on screen.
  function onMenuClose(reason: MenuCloseReason) {
    if (reason === "select") return;
    closeMenu(reason === "escape");
  }

  async function toggleMute(board: Board) {
    const scope: NotificationScope = { kind: "board", board: board.board };
    if (props.notificationBusy(scope)) return;
    setMenuError(null);
    const saved = await props.onNotificationMute(scope, !props.notificationMuted(scope));
    if (menu()?.board !== board.board) return;
    if (saved) closeMenu();
    else setMenuError(t("notify.error"));
  }

  async function restore(board: Board) {
    if (restoring() !== null) return;
    setMenuError(null);
    setRestoring(board.board);
    let refused: string | null;
    try {
      refused = await props.onRestoreBoard(board);
    } finally {
      setRestoring((current) => (current === board.board ? null : current));
    }
    if (menu()?.board !== board.board) return;
    if (refused === null) closeMenu();
    else setMenuError(refused);
  }

  function runMenuAction(board: Board, action: BoardMenuAction) {
    switch (action) {
      case "share":
        closeMenu();
        setSettings({ board: board.board, tab: "share" });
        return;
      case "settings":
        closeMenu();
        setSettings({ board: board.board, tab: "settings" });
        return;
      case "info":
        closeMenu();
        setInfoId(board.board);
        return;
      case "mute":
        void toggleMute(board);
        return;
      case "archive":
      case "delete":
        closeMenu();
        setConfirm({ board, action });
        return;
      case "restore":
        void restore(board);
        return;
    }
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
                  <li class="boards-page__row-item">
                    <button
                      class="boards-page__row"
                      type="button"
                      aria-label={t("boards.open", { name: board.name })}
                      aria-keyshortcuts="ContextMenu Shift+F10"
                      onClick={() => {
                        if (menu() !== null) closeMenu(false);
                        props.onOpenBoard(board.board);
                      }}
                      onContextMenu={(event) => {
                        if (shouldYieldToNativeContextMenu(event)) return;
                        event.preventDefault();
                        openMenu(board, event.currentTarget, {
                          x: event.clientX,
                          y: event.clientY,
                        });
                      }}
                      onKeyDown={(event) => {
                        if (!isContextMenuKey(event)) return;
                        event.preventDefault();
                        openMenu(board, event.currentTarget, null);
                      }}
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
                    <IconButton
                      icon="more"
                      label={t("boards.more", { name: board.name })}
                      size="sm"
                      class="boards-page__row-more"
                      data-board-menu={board.board}
                      ariaHasPopup="menu"
                      ariaExpanded={menu()?.board === board.board}
                      onClick={(event) => {
                        if (menu()?.board === board.board) {
                          closeMenu();
                          return;
                        }
                        openMenu(board, event.currentTarget, null);
                      }}
                    />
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
      <MenuPanel
        anchor={menu()?.anchor}
        point={menu()?.point ?? null}
        open={menu() !== null && menuBoard() !== null}
        onClose={onMenuClose}
        retainFocusOnSelect
        align="start"
        minWidth={200}
        maxWidth={248}
        label={t("boards.more", { name: menuBoard()?.name ?? "" })}
        panelRef={(element) => {
          boardMenuPanel = element;
          const current = menu();
          if (current !== null) {
            element.dataset.boardMenu = current.board;
            element.dataset.boardMenuPanel = current.board;
          }
        }}
      >
        <Show when={menuBoard()}>
          {(board) => (
            <For
              keyed={false}
              each={boardMenuItems({
                board: board(),
                account: props.account,
                soloLocal: props.soloLocal,
                muted: props.notificationMuted({ kind: "board", board: board().board }),
                muteBusy: props.notificationBusy({ kind: "board", board: board().board }),
                actionBusy: restoring() === board().board,
              })}
            >
              {(item) => (
                <>
                  <Show when={item().separatorBefore}>
                    <MenuSeparator />
                  </Show>
                  <MenuItem
                    icon={item().icon}
                    label={item().label}
                    danger={item().danger}
                    ariaDisabled={item().disabled}
                    data-board-action={item().action}
                    onSelect={() => runMenuAction(board(), item().action)}
                  />
                </>
              )}
            </For>
          )}
        </Show>
        <Show when={menuError()}>
          <p class="field__error" role="alert">
            {menuError()}
          </p>
        </Show>
      </MenuPanel>
      <Show when={settings()}>
        {(pending) => (
          <Show when={boardById(pending().board)}>
            {(board) => (
              <BoardSettingsSheet
                board={board}
                account={props.account}
                soloLocal={props.soloLocal}
                users={props.users}
                bots={props.bots}
                computers={props.computers}
                commands={props.commands}
                initialTab={pending().tab}
                onRefresh={async () => {
                  await props.refresh();
                }}
                onOpenAutomations={() => {
                  setSettings(null);
                  props.onNavigate("automations");
                }}
                onClose={() => setSettings(null)}
              />
            )}
          </Show>
        )}
      </Show>
      <Show when={boardById(infoId())}>
        {(board) => (
          <BoardInfoDialog
            board={board()}
            users={props.users}
            soloLocal={props.soloLocal}
            onClose={() => setInfoId(null)}
          />
        )}
      </Show>
      <Show when={confirm()} keyed>
        {(pending) => (
          <BoardConfirmDialog
            board={pending.board}
            action={pending.action}
            onConfirm={() =>
              pending.action === "archive"
                ? props.onArchiveBoard(pending.board)
                : props.onDeleteBoard(pending.board)
            }
            onClose={() => setConfirm(null)}
          />
        )}
      </Show>
    </section>
  );
}
