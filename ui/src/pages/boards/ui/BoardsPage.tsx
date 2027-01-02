import { Show } from "solid-js";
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
import type { WorkPlanStore } from "@/shared/lib/chat";
import type { BoardFocusRequest, TaskOpenOptions } from "@/shared/lib/domain";
import type { TaskFormResult } from "@/widgets/task-form-sheet";
import type { BoardDetailCache } from "../model/boardDetailCache";
import AllTasksView from "./AllTasksView";
import BoardView, { type BoardTaskReveal } from "./BoardView";
import "./BoardsPage.css";

export type BoardSection = "all-tasks" | "board";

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
  // The persistent work-progress store shared by Board cards and Task cards.
  workPlans?: WorkPlanStore;
  // The Boards store's Board detail snapshots and Task seed for cold opens.
  detailCache?: BoardDetailCache;
  storeTasks?: () => TaskView[];
  storeTasksLoaded?: () => boolean;
  boards: () => Board[];
  archivedBoards: () => Board[];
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
  onNavigate: (next: "chats" | "all-tasks" | "automations") => void;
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
}

// The Boards surface: an open Board and the All Tasks read across Groups and
// Boards. An open Board is a container of its own, so this page hands it to
// BoardView with the Board's identifier.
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
            workPlans={props.workPlans}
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
          workPlans={props.workPlans}
          attention={props.attention}
          events={props.events}
          openings={props.openings}
          onOpenTask={props.onOpenTask}
          onOpenBoard={props.onOpenBoard}
          onBack={() => props.onNavigate("chats")}
          onTaskCreated={props.onTaskCreated}
          soloLocal={props.soloLocal?.()}
          onOpenSource={props.onOpenSource}
        />
      </Show>
    </>
  );
}
