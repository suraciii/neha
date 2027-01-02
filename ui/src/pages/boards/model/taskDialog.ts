import type {
  Account,
  BoardView,
  Bot,
  Commands,
  Computer,
  Group,
  OutgoingDraftValues,
  TaskView,
  UnreadThreadSummary,
  User,
  VaultEntry,
  VaultRequest,
} from "@/shared/api";
import type { WorkPlanStore } from "@/shared/lib/chat";
import type { TaskTarget } from "@/shared/lib/domain";
import type { ActionTarget } from "@/shared/lib/navigation";
import type { TaskOpenWaitFocus, TaskRefCardReference } from "@/widgets/answer-cards";
import type { TaskThreadCache } from "./taskThreadCache";

// The Task card's public boundary. It opens above whichever list the reader
// was on and owns its own related-Task trail, page layer, and reply drafts.
export interface TaskDialogProps {
  target: TaskTarget;
  // The card's snapshot, so the first paint names the Task before the dialog's
  // own reads land. The dialog re-reads authoritative state and never keeps a
  // stale snapshot over it.
  initialTask?: TaskView | null;
  initialTitle?: string | null;
  focusMessage?: string | null;
  account: Account;
  boards: BoardView[];
  groups: Group[];
  users: User[];
  bots: Bot[];
  computers: Computer[];
  credentials: VaultRequest[];
  vaultEntries: VaultEntry[];
  approvalDecisions?: () => Record<
    string,
    { decided: boolean; lasting?: boolean; outgoingDraft?: OutgoingDraftValues }
  >;
  commands: Commands;
  events: () => number;
  pageEvents: number;
  peopleEvents?: number;
  soloLocal?: boolean;
  publicPagesEnabled?: boolean;
  onVaultChanged: () => void;
  onOpenBotChat: (bot: string) => void;
  // Opens the Bot's own Computer settings from a queued Run's hint, without
  // stopping the Run or its queue entry.
  onOpenBotComputerSettings?: (bot: string) => void;
  // Opens the Computer add flow from a queued Run's hint, without stopping it.
  onOpenComputers?: () => void;
  onOpenApprovalsSettings?: () => void;
  // Opens Settings → Models from a dictation notice that has no voice Model
  // yet. Absent leaves the notice as guidance text.
  onOpenModelsSettings?: () => void;
  onOpenAction?: (target: ActionTarget) => Promise<string | null> | string | null;
  onOpenAllTasks?: () => void;
  onOpenGroupBoard?: (group: string) => void;
  focusWait?: TaskOpenWaitFocus;
  onOpenTaskRef?: (
    reference: TaskRefCardReference,
    waitFocus?: TaskOpenWaitFocus,
  ) => Promise<string | null> | string | null;
  // The reader chooses the source explicitly; closing never jumps.
  onOpenSource: (target: TaskTarget) => void;
  onClose: () => void;
  onTaskChanged?: (target: TaskTarget) => void;
  // Whether the Task currently shown is hidden by the source list's filter.
  // The dialog only reports this; the list keeps its filter and scroll.
  outsideFilter?: (taskId: string) => boolean;
  // Registers the dialog's internal Back handler. Returning true consumes one
  // system Back step inside the card (page layer or related-Task trail).
  onRegisterBack?: (handler: () => boolean) => void;
  // A Board's next personal request, when another one waits for the reader.
  nextRequest?: { label: string; onOpen: () => void } | null;
  // Persisted read state for marking a Task's Thread read on open and placing
  // the "New since last visit" divider.
  readSeqs?: Record<string, string>;
  readBaselineSeq?: string | null;
  unreadThreads?: Record<string, Record<string, UnreadThreadSummary>>;
  onMarkThreadRead?: (conversationId: string, threadId: string, upToSeq?: string | null) => void;
  onActiveThreadChange?: (threadId: string | null) => void;
  // The Chat runtime's Thread snapshots, reused for a Task's discussion.
  threadCache?: TaskThreadCache;
  // The persistent work-progress store shared by every surface.
  workPlans?: WorkPlanStore;
  // True while the Space connection is uncertain; live Task state hides until
  // the next authoritative read, matching BoardView and AllTasksView.
  connectionUncertain?: boolean;
}

export interface BoardScopeMenuProps {
  label: string;
  current: { kind: "all" } | { kind: "board"; boardId: string };
  boards: BoardView[];
  account: Account;
  onAllTasks: () => void;
  onOpenBoard: (boardId: string) => void;
}

export interface AllTasksViewProps {
  account: Account;
  boards: BoardView[];
  archivedBoards: BoardView[];
  groups: Group[];
  users: User[];
  bots: Bot[];
  commands: Commands;
  workPlans?: WorkPlanStore;
  attention: () => import("@/shared/api").AttentionEntry[];
  events: () => number;
  openings: () => number;
  onOpenTask: (task: TaskView, options?: import("@/shared/lib/domain").TaskOpenOptions) => void;
  onOpenBoard: (boardId: string) => void;
  // Opens a Task's own Board or Group Thread from its quick menu. Absent keeps
  // a Board source on onOpenBoard and hides a Group source.
  onOpenSource?: (task: TaskView) => void;
  // The phone's one-surface Back step, matching the other workspace views.
  // Absent leaves the header without a Back control.
  onBack?: () => void;
  onTaskCreated?: (result: import("@/widgets/task-form-sheet").TaskFormResult) => void;
  soloLocal?: boolean;
  connectionUncertain?: boolean;
}
