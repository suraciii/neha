import type { JSX } from "@solidjs/web";
import {
  createEffect,
  createMemo,
  createSignal,
  createUniqueId,
  For,
  onCleanup,
  onSettled,
  Show,
  untrack,
} from "solid-js";
import { BotAvatar } from "@/entities/bot";
import type { Account, Bot, BotPicture, Commands, TaskView, WorkPlanSummary } from "@/shared/api";
import { locale, type MessageKey, t } from "@/shared/i18n";
import {
  isTerminalTaskState,
  type WorkProgressState,
  workProgressEntryVisible,
  workProgressStateOf,
} from "@/shared/lib/chat";
import { botDisplayName } from "@/shared/lib/computers";
import {
  BOARD_TASK_LANES,
  type BoardTaskLane,
  boardTaskLane,
  buildThreadLink,
  isLiveInfoNotRunning,
  isTaskUnattended,
  noTaskFilter,
  openNeeds,
  sortBoardTasks,
  spaceExternalOrigin,
  type TaskFilter,
  type TaskLiveInfo,
  type TaskPermissions,
  type TaskRequestItem,
  taskDisplayTitle,
  taskExecutor,
  taskFilterActive,
  taskFilterAssignees,
  taskFilterTags,
  taskMatchesFilter,
  taskStalledAge,
  tasksById,
  unknownNeeds,
} from "@/shared/lib/domain";
import { messageFor } from "@/shared/lib/errors";
import { dateTimeLabel } from "@/shared/lib/format";
import {
  createNarrowViewport,
  createNowTicker,
  isContextMenuKey,
  shouldYieldToNativeContextMenu,
  useReducedMotion,
} from "@/shared/lib/interaction";
import { compareSeq } from "@/shared/lib/primitives";
import Badge from "@/shared/ui/Badge";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import ConfirmDialog from "@/shared/ui/ConfirmDialog";
import CopyLinkFeedback, { createCopyLinkFeedback } from "@/shared/ui/CopyLinkFeedback";
import Disclosure from "@/shared/ui/Disclosure";
import EmptyState from "@/shared/ui/EmptyState";
import { Select } from "@/shared/ui/Field";
import FilterChip from "@/shared/ui/FilterChip";
import Icon, { type IconName } from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import { MenuItem, MenuPanel, MenuSeparator } from "@/shared/ui/Menu";
import { WorkProgressCardRow } from "@/shared/ui/WorkProgress";
import { type TaskMenuSource, taskMenuActionCount } from "../model/taskMenu";
import TaskCardMenu from "./TaskCardMenu";
import "./BoardLanes.css";

// The container a Task belongs to, as a card in the All Tasks overview names
// it: a Board (kanban) or a Group (users). The caller resolves the label from
// readable records; an unresolvable source returns null and the card omits it.
export interface BoardTaskSource {
  icon: "kanban" | "users";
  label: string;
}

interface BoardTaskLanesProps {
  // A container identity: when the reader switches Boards or Groups, the
  // archived/done views reset instead of staying open over a fresh list.
  containerKey?: string;
  // Every Task the Board can read. Dependency names resolve from this list
  // before the filter hides a lane, so one card never changes another's reason.
  tasks: TaskView[];
  // Archived Tasks are loaded lazily only after the reader opens Archived.
  archivedTasks?: TaskView[];
  archivedTasksLoaded?: boolean;
  archivedTasksLoading?: boolean;
  archivedTasksError?: string | null;
  onLoadArchived?: (force?: boolean) => void | Promise<void>;
  // Archives every archivable completed Task in this container.
  onArchiveCompleted?: () => Promise<void>;
  onCreateTask?: () => void;
  titles: Record<string, string>;
  bots: Bot[];
  deletedBots?: Array<{ bot: string; name: string }>;
  filter: TaskFilter;
  // The reader's answerable requests on each Task, projected by request
  // identity. A Task with several requests still counts once in its lane.
  requestEntries?: Record<string, TaskRequestItem[]>;
  // How many other Tasks directly wait on this one.
  dependentsByTask?: Record<string, number>;
  // Optional Thread reply count per Task so active Draft discussions surface
  // at the top of Backlog and carry their reply count.
  threadReplyCountOf?: (task: TaskView) => number;
  // Optional unread indicator for Tasks whose Thread has unread replies.
  threadUnreadOf?: (task: TaskView) => boolean;
  // Optional live active-Run check for Draft Tasks so a freshly started
  // alignment Run shows activity even before its first reply lands.
  activeDraftRunOf?: (task: TaskView) => boolean;
  // Optional live execution-state projection per Task (`waiting | running |
  // failed | idle` + last Thread activity). Returning `null` keeps the card
  // quiet while live signals are still loading.
  liveOf?: (task: TaskView) => TaskLiveInfo | null;
  // Optional live work-progress summary lookup, preferring the shared store.
  workPlanOf?: (task: TaskView) => WorkPlanSummary | null;
  // One reliable, already-authorized attachment hint; never a guess.
  attachmentOf?: (task: TaskView) => BoardTaskAttachment | null;
  // The All Tasks overview names each card's source instead of its labels; a
  // Board card omits sourceOf and keeps its own labels.
  sourceOf?: (task: TaskView) => BoardTaskSource | null;
  // Empty copy for the list's own empty state, so the overview distinguishes
  // "no Tasks" from "no Task matches these filters".
  emptyTitle?: string;
  emptyDescription?: string;
  onFilterChange: (filter: TaskFilter) => void;
  // The page owns the Filter trigger above the lanes. Clearing from the empty
  // result returns the keyboard there, or to a control in the still-open panel.
  onFilterCleared?: () => void;
  onOpen: (task: TaskView) => void;
  // Task-card quick actions. Every capability is optional: a caller that does
  // not supply the Account, commands, and permission table keeps the plain
  // cards it always had.
  account?: Account;
  commands?: Commands;
  permissionsOf?: (task: TaskView) => TaskPermissions | null;
  onEdit?: (task: TaskView) => void;
  onSetReady?: (task: TaskView) => void;
  // Runs after a quick action wrote, so the Board or overview rereads its Tasks.
  onTaskChanged?: (task: TaskView) => void;
  // Show the source jump when the Task's Board or Group can be resolved.
  // BoardView omits it because the card already sits in its Board.
  showOpenSource?: boolean;
  onOpenSource?: (task: TaskView) => void;
  // Restricts the source jump per Task when only some containers are openable.
  canOpenSource?: (task: TaskView) => boolean;
  // The Task the reader came back from. Focus lands on its card, or on the
  // list itself when the Task left the lanes.
  restoreFocus?: string | null;
  onFocusRestored?: () => void;
  // The Group reading variant: narrow screens read one continuous directory
  // (with direct requests promoted first), while wide screens keep four
  // columns whose working items are light cards and whose history stays flat.
  groupReading?: boolean;
  // Filter and create actions rendered in the current-group bar (narrow) or
  // the tasks bar (wide) for the Group Board.
  barActions?: JSX.Element;
  // Clearable filter summary shown under the Group Board's bar while a filter
  // is active.
  filterInfo?: JSX.Element;
  // Tells the page when the Group Board shows its archived view so the
  // active-task filter entry can leave the header.
  onArchiveViewChange?: (showing: boolean) => void;
  // The visible view-switch tab to receive focus when returning from Archived
  // and the Group Board entry that opened it is gone.
  archiveReturnFallback?: () => HTMLElement | undefined;
}

export interface BoardTaskAttachment {
  icon: "image" | "file" | "book";
  label: string;
}

export interface BoardTaskFilterProps {
  // Every Task the list holds, used for the options and the filtered count.
  tasks: TaskView[];
  bots: Bot[];
  deletedBots?: Array<{ bot: string; name: string }>;
  filter: TaskFilter;
  // Active (`claimed` / `in_progress`) Tasks with idle or failed live activity.
  notRunningCount?: number;
  // Optional live predicate used for the visible-count summary when `notRunning`
  // is active.
  isTaskNotRunning?: (task: TaskView) => boolean;
  // The expanded panel, owned by the page that also owns the Filter toggle.
  open: boolean;
  onOpenChange: (open: boolean) => void;
  onFilterChange: (filter: TaskFilter) => void;
  onFilterCleared?: () => void;
  panelRef?: (element: HTMLDivElement | undefined) => void;
}

// The lanes stack when the Board's content area is this narrow. It is the
// content measure, not the window: an open roster or a resized shell decides
// how much room the lanes actually have.
const STACKED_WIDTH = 880;
// The stacked group scroll margins are 48px of current-group bar plus the
// eight-pixel reading gap. Keep the geometry fallback on that same contract.
const READING_LINE_FALLBACK = 56;

const LANE_ICONS: Record<BoardTaskLane, IconName | null> = {
  todo: "clock",
  doing: "play",
  attention: "alert",
  done: "check",
  canceled: null,
};

// The Group reading Board keeps its own quiet icon set: the shared lanes keep
// the standalone Board and All Tasks glyphs.
const GROUP_LANE_ICONS: Record<BoardTaskLane, IconName | null> = {
  todo: "inbox",
  doing: "clock",
  attention: "alert",
  done: "check",
  canceled: null,
};

const LANE_LABELS: Record<BoardTaskLane, MessageKey> = {
  todo: "boards.lane.todo",
  doing: "boards.lane.doing",
  attention: "boards.lane.attention",
  done: "boards.lane.done",
  canceled: "boards.lane.canceled",
};

// Attention first on a phone, then the work in hand, then what waits and what
// finished: the same projection as the wide columns, only reordered for
// reading. Canceled work stays folded below in both.
const STACKED_ORDER: BoardTaskLane[] = ["attention", "doing", "todo", "done"];

type ReadingLane = BoardTaskLane | "direct";

interface ReadingGroup {
  key: ReadingLane;
  items: TaskView[];
}

function firstFilterControl(panel: HTMLElement | undefined): HTMLElement | undefined {
  return (
    panel?.querySelector<HTMLElement>(
      ".chip:not(:disabled), select:not(:disabled), input:not(:disabled)",
    ) ?? undefined
  );
}

// A clear removes the control that was pressed. The page keeps its Filter
// trigger, while an open panel keeps its choices; focus one of those surviving
// controls instead of letting the keyboard fall to the document body.
export function focusTaskFilterAfterClear(
  panel: HTMLDivElement | undefined,
  trigger: HTMLButtonElement | undefined,
): void {
  const target = panel?.isConnected ? firstFilterControl(panel) : undefined;
  (target ?? (trigger?.isConnected ? trigger : undefined))?.focus();
}

interface TaskReason {
  text: string;
  tone: "draft" | "waiting" | "ready" | "in_progress" | "blocked" | "failed";
  icon: IconName | null;
}

// A readable name for one Bot id, or null when this page cannot resolve it.
// The same lookup feeds the filter panel, so its choices and a card's person
// never disagree or leak the internal id.
function botNameOf(
  id: string,
  bots: Bot[],
  deletedBots?: Array<{ bot: string; name: string }>,
): string | null {
  const known = bots.find((bot) => bot.id === id);
  if (known) return botDisplayName(known, bots, []);
  const deleted = deletedBots?.find((bot) => bot.bot === id);
  if (deleted) return t("group.botDeleted", { name: deleted.name });
  return null;
}

// The filter panel and its compact summary. The page renders this above the
// task scroll port so the narrowing stays in view while the lanes scroll; the
// summary repeats the active choice and the visible count once the panel folds.
export function BoardTaskFilter(props: BoardTaskFilterProps) {
  let root: HTMLDivElement | undefined;
  let focusPanel = false;
  const [retainNotRunning, setRetainNotRunning] = createSignal(false);
  const filtered = () => taskFilterActive(props.filter);
  const tags = createMemo(() => taskFilterTags(props.tasks));
  const assignees = createMemo(() => taskFilterAssignees(props.tasks));
  createEffect(
    () => [props.open, props.filter.notRunning === true] as const,
    ([open, active]) => {
      if (!open) setRetainNotRunning(false);
      else if (active) setRetainNotRunning(true);
    },
  );
  const retainedAssignee = () => {
    const chosen = props.filter.assignee;
    return chosen !== null && chosen !== "" && !assignees().includes(chosen) ? chosen : null;
  };
  const assigneeValue = () => {
    const chosen = props.filter.assignee;
    return chosen === null ? "any" : chosen === "" ? "none" : chosen;
  };
  const botOption = (id: string) =>
    botNameOf(id, props.bots, props.deletedBots) ?? t("boards.task.botUnavailable");
  const activeParts = () => {
    const parts: string[] = [];
    if (props.filter.notRunning === true) {
      parts.push(t("task.filter.notRunning"));
    }
    const chosen = props.filter.assignee;
    if (chosen !== null) {
      parts.push(chosen === "" ? t("task.unassigned") : botOption(chosen));
    }
    parts.push(...props.filter.tags);
    return parts;
  };
  const summary = () => activeParts().join(" · ");
  const visibleCount = () =>
    props.tasks.filter((task) => taskMatchesFilter(task, props.filter, props.isTaskNotRunning))
      .length;
  const showNotRunningChip = () =>
    (props.notRunningCount ?? 0) > 0 || props.filter.notRunning === true || retainNotRunning();
  const notRunningChipLabel = () => {
    const count = props.notRunningCount ?? 0;
    return count > 0 ? t("task.filter.notRunningCount", { count }) : t("task.filter.notRunning");
  };

  function toggleNotRunning() {
    props.onFilterChange({
      ...props.filter,
      notRunning: props.filter.notRunning === true ? undefined : true,
    });
  }

  function toggleTag(tag: string) {
    const chosen = props.filter.tags;
    props.onFilterChange({
      ...props.filter,
      tags: chosen.includes(tag) ? chosen.filter((value) => value !== tag) : [...chosen, tag],
    });
  }

  function chooseAssignee(value: string) {
    props.onFilterChange({
      ...props.filter,
      assignee: value === "any" ? null : value === "none" ? "" : value,
    });
  }

  function clearFilters() {
    props.onFilterChange(noTaskFilter());
    props.onFilterCleared?.();
  }

  // The summary disappears when it opens the panel, so the keyboard moves to
  // the panel's first control the way a menu hands focus to its first item.
  createEffect(
    () => props.open,
    (open) => {
      if (!open || !focusPanel) return;
      focusPanel = false;
      queueMicrotask(() => {
        const panel = root?.querySelector<HTMLElement>(".board-lanes__filter-panel");
        const first = panel?.querySelector<HTMLElement>(
          "button:not(:disabled), select:not(:disabled)",
        );
        first?.focus();
      });
    },
  );

  return (
    <Show when={filtered() || props.open}>
      <div
        class="task-filter"
        ref={(element) => {
          root = element;
        }}
      >
        <div class="task-filter__inner">
          <Show when={props.open}>
            <div
              class="board-lanes__filter-panel"
              id="board-task-filter-panel"
              ref={(element) => props.panelRef?.(element)}
            >
              <Show when={showNotRunningChip()}>
                <fieldset class="board-lanes__tags" aria-label={t("task.filter.status")}>
                  <FilterChip active={props.filter.notRunning === true} onClick={toggleNotRunning}>
                    {notRunningChipLabel()}
                  </FilterChip>
                </fieldset>
              </Show>
              <Show when={tags().length > 0}>
                <fieldset class="board-lanes__tags" aria-label={t("task.filter.tags")}>
                  <FilterChip
                    active={props.filter.tags.length === 0}
                    onClick={() => props.onFilterChange({ ...props.filter, tags: [] })}
                  >
                    {t("task.filter.allTags")}
                  </FilterChip>
                  <For each={tags()}>
                    {(tag) => (
                      <FilterChip
                        active={props.filter.tags.includes(tag)}
                        onClick={() => toggleTag(tag)}
                      >
                        {tag}
                      </FilterChip>
                    )}
                  </For>
                </fieldset>
              </Show>
              <Show
                when={assignees().length > 0 || props.tasks.some((task) => task.assignee === null)}
              >
                <label class="board-lanes__assignee" for="board-task-assignee">
                  <span>{t("task.filter.assignee")}</span>
                  <Select
                    id="board-task-assignee"
                    value={assigneeValue()}
                    onChange={(event) => chooseAssignee(event.currentTarget.value)}
                  >
                    <option value="any">{t("task.filter.anyone")}</option>
                    <option value="none">{t("task.unassigned")}</option>
                    <Show when={retainedAssignee()}>
                      {(id) => <option value={id()}>{botOption(id())}</option>}
                    </Show>
                    <For each={assignees()}>
                      {(id) => <option value={id}>{botOption(id)}</option>}
                    </For>
                  </Select>
                </label>
              </Show>
              <Show when={filtered()}>
                <Button variant="quiet" class="board-lanes__clear" onClick={clearFilters}>
                  {t("task.filter.clear")}
                </Button>
              </Show>
            </div>
          </Show>
          <Show when={filtered() && !props.open}>
            <div class="task-filter__summary">
              <button
                type="button"
                class="task-filter__open"
                aria-label={t("task.filter.edit", { summary: summary() })}
                onClick={() => {
                  focusPanel = true;
                  props.onOpenChange(true);
                }}
              >
                <Icon name="filter" size="sm" />
                <span class="task-filter__text">{summary()}</span>
                <span class="task-filter__count">
                  {t("task.filter.resultCount", { count: visibleCount() })}
                </span>
              </button>
              <IconButton
                icon="x"
                label={t("task.filter.clear")}
                class="task-filter__clear"
                onClick={clearFilters}
              />
            </div>
          </Show>
        </div>
      </div>
    </Show>
  );
}

// The scroll container the sticky lane titles travel inside. The list may sit
// in a Board page or the All Tasks desk; both own the vertical scroll.
function scrollHostOf(element: HTMLElement): HTMLElement | Window {
  let node = element.parentElement;
  while (node !== null && node !== document.body && node !== document.documentElement) {
    const overflow = window.getComputedStyle(node).overflowY;
    if (overflow === "auto" || overflow === "scroll" || overflow === "overlay") return node;
    node = node.parentElement;
  }
  return window;
}

// At the end of the scroll the last group's heading may never reach the top:
// the content simply runs out. The last group is then the one in view, so the
// jump control stays on it instead of retiring to the group above.
function atScrollEnd(host: HTMLElement | Window): boolean {
  if (host instanceof HTMLElement) {
    return (
      host.scrollHeight > host.clientHeight + 1 &&
      host.scrollTop + host.clientHeight >= host.scrollHeight - 2
    );
  }
  const doc = document.documentElement;
  const height = window.innerHeight || doc.clientHeight;
  const scrollHeight = Math.max(doc.scrollHeight, document.body?.scrollHeight ?? 0);
  return scrollHeight > height + 1 && window.scrollY + height >= scrollHeight - 2;
}

function nextFrame(callback: () => void): number {
  if (typeof requestAnimationFrame === "function") return requestAnimationFrame(() => callback());
  return window.setTimeout(callback, 0) as unknown as number;
}

function cancelFrame(id: number): void {
  if (typeof cancelAnimationFrame === "function") cancelAnimationFrame(id);
  else window.clearTimeout(id);
}

interface LaneGeometry {
  lane: ReadingLane;
  top: number;
  bottom: number;
}

// A Board's own Task rows, grouped into four reading lanes. A Task has one
// entry, one assignee, and at most one dependency sentence; the lane count and
// the cards always describe the same visible set.
export default function BoardTaskLanes(props: BoardTaskLanesProps) {
  const [canceledOpen, setCanceledOpen] = createSignal(false);
  const [folded, setFolded] = createSignal<Record<string, boolean>>({});
  const [width, setWidth] = createSignal(0);
  const [current, setCurrent] = createSignal<ReadingLane | null>(null);
  const [jumpOpen, setJumpOpen] = createSignal(false);
  const [jumpAnchor, setJumpAnchor] = createSignal<HTMLButtonElement>();
  const [menuTarget, setMenuTarget] = createSignal<{
    taskId: string;
    anchor: HTMLElement;
    point: { x: number; y: number } | null;
    commands: Commands;
  } | null>(null);
  const [menuOpen, setMenuOpen] = createSignal(false);
  const cardMenuId = createUniqueId();
  const [actionError, setActionError] = createSignal<string | null>(null);
  const copyLinkFeedback = createCopyLinkFeedback();
  createEffect(
    () => props.containerKey,
    () => {
      copyLinkFeedback.clear();
    },
  );
  const [showArchived, setShowArchived] = createSignal(false);
  const [doneExpanded, setDoneExpanded] = createSignal(false);
  const [archiveBusy, setArchiveBusy] = createSignal(false);
  const [confirmArchiveCompleted, setConfirmArchiveCompleted] = createSignal(false);
  const [confirmError, setConfirmError] = createSignal<string | null>(null);
  const narrowViewport = createNarrowViewport();
  const now = createNowTicker();
  const reducedMotion = useReducedMotion();
  let root: HTMLDivElement | undefined;
  let scrollHost: HTMLElement | Window = window;
  let frame = 0;
  let stopListening: (() => void) | undefined;
  let lastRestored: string | null = null;
  let pendingFocus: string | null = null;
  let jumpMenu: HTMLDivElement | undefined;
  let focusInLanes = false;
  let lastOpenOrder: Array<{ task: string; thread: string }> = [];
  let savedScrollTop = 0;
  let archiveFocusAction: "none" | "enter" | "return" = "none";
  let archiveReturnTarget: HTMLElement | undefined;
  let archiveReturnKind: "jump" | "archive-link" | "empty-archive" | undefined;
  const laneElements = new Map<ReadingLane, HTMLElement>();

  onCleanup(() => {
    stopListening?.();
    if (frame !== 0) cancelFrame(frame);
    frame = 0;
    jumpMenu = undefined;
  });

  createEffect(
    () => props.containerKey,
    (key, previous) => {
      if (previous === undefined || key === previous) return;
      archiveFocusAction = "none";
      archiveReturnTarget = undefined;
      archiveReturnKind = undefined;
      setShowArchived(false);
      setDoneExpanded(false);
      setConfirmArchiveCompleted(false);
    },
  );

  onSettled(() => {
    if (!root) return;
    scrollHost = scrollHostOf(root);
    const doc = root.ownerDocument;
    const onScroll = () => scheduleMeasure();
    const onResize = () => scheduleMeasure();
    const onFonts = () => scheduleMeasure();
    const insideLanes = (target: EventTarget | null) =>
      target instanceof Node &&
      (root?.contains(target) === true ||
        (jumpMenu?.isConnected === true && jumpMenu.contains(target)));
    const onLaneFocusIn = (event: FocusEvent) => {
      if (insideLanes(event.target)) focusInLanes = true;
    };
    const onLaneFocusOut = (event: FocusEvent) => {
      const next = event.relatedTarget;
      // A null related target is how jsdom and browsers report the focused
      // node itself being removed. Preserve the fact that focus belonged to
      // the lanes so the layout change can move it to the list fallback.
      if (next instanceof Node && next !== doc.body) focusInLanes = insideLanes(next);
    };
    const onDocumentFocusIn = (event: FocusEvent) => {
      focusInLanes = insideLanes(event.target);
    };
    scrollHost.addEventListener("scroll", onScroll, { passive: true });
    // A scroll event does not bubble, so a capture listener on the document
    // hears every ancestor that scrolls, even one whose overflow style is not
    // observable from here.
    doc.addEventListener("scroll", onScroll, { capture: true, passive: true });
    root.addEventListener("focusin", onLaneFocusIn);
    root.addEventListener("focusout", onLaneFocusOut);
    doc.addEventListener("focusin", onDocumentFocusIn);
    window.addEventListener("resize", onResize);
    window.addEventListener("orientationchange", onResize);
    doc.fonts?.addEventListener?.("loadingdone", onFonts);
    void doc.fonts?.ready?.then(() => scheduleMeasure());
    let observer: ResizeObserver | undefined;
    if (typeof ResizeObserver !== "undefined") {
      observer = new ResizeObserver(() => scheduleMeasure());
      observer.observe(root);
      if (scrollHost instanceof HTMLElement) observer.observe(scrollHost);
    }
    stopListening = () => {
      observer?.disconnect();
      scrollHost.removeEventListener("scroll", onScroll);
      doc.removeEventListener("scroll", onScroll, { capture: true });
      root.removeEventListener("focusin", onLaneFocusIn);
      root.removeEventListener("focusout", onLaneFocusOut);
      doc.removeEventListener("focusin", onDocumentFocusIn);
      window.removeEventListener("resize", onResize);
      window.removeEventListener("orientationchange", onResize);
      doc.fonts?.removeEventListener?.("loadingdone", onFonts);
    };
    measure();
  });

  // Lane order, the folded Canceled list, and the jump menu follow the
  // Board's measured content width. The stacked visuals in BoardLanes.css use
  // the same 880px threshold through the Board's size container, so a docked
  // Thread on a wide window never changes a card's style without stacking the
  // lanes.
  const stacked = () => {
    const measured = width();
    if (measured > 0) return measured < STACKED_WIDTH;
    // Before the first measurement (and in a test DOM with no layout) the
    // phone query stands in for the content area.
    return narrowViewport();
  };
  const groupReading = () => props.groupReading === true;
  const groupNarrow = () => groupReading() && stacked();

  createEffect(
    () =>
      `${props.filter.tags.join("\u0000")}\u0001${props.filter.assignee ?? ""}\u0002${props.filter.notRunning === true ? "1" : "0"}`,
    () => {
      setFolded({});
    },
  );

  const byTask = createMemo(() => tasksById(props.tasks));
  function taskIsNotRunning(task: TaskView): boolean {
    if (props.liveOf !== undefined) {
      return isLiveInfoNotRunning(task, props.liveOf(task), now());
    }
    return isTaskUnattended(task, { waiting: requestCount(task) > 0 });
  }
  const visible = createMemo(() =>
    props.tasks.filter((task) => taskMatchesFilter(task, props.filter, taskIsNotRunning)),
  );

  function itemsFor(task: TaskView): TaskRequestItem[] {
    return props.requestEntries?.[task.task] ?? [];
  }

  // A Task's request count decides its place in Needs attention. A card with
  // several requests counts them for its chip while its lane still counts the
  // Task once.
  function requestCount(task: TaskView): number {
    return itemsFor(task).length;
  }

  // A Task between Runs that still holds an unanswered request is projected
  // into Needs attention for reading only; its lifecycle state stays
  // `in_progress` so a Bot's explicit blocked reason never races it.
  function effectiveLane(task: TaskView): BoardTaskLane {
    if (task.state === "in_progress" && requestCount(task) > 0) return "attention";
    return boardTaskLane(task.state);
  }

  // In the Group reading variant a direct request moves the Task to the front
  // of the narrow directory, and to the top of the Needs attention column on a
  // wide screen, without changing its stored state.
  function readingLane(task: TaskView): BoardTaskLane {
    if (task.state === "canceled") return "canceled";
    if (requestCount(task) > 0) return "attention";
    return boardTaskLane(task.state);
  }

  const ordered = createMemo(() =>
    sortBoardTasks(
      visible(),
      requestCount,
      (task) =>
        task.state === "draft" &&
        ((props.threadReplyCountOf?.(task) ?? 0) > 0 || props.activeDraftRunOf?.(task) === true),
    ),
  );
  const laneTasks = createMemo(() => {
    const groups = new Map<BoardTaskLane, TaskView[]>();
    for (const lane of [...BOARD_TASK_LANES, "canceled" as const]) groups.set(lane, []);
    for (const task of ordered()) {
      groups.get(groupReading() ? readingLane(task) : effectiveLane(task))?.push(task);
    }
    return groups;
  });
  const directTasks = createMemo(() =>
    groupReading()
      ? ordered().filter((task) => task.state !== "canceled" && requestCount(task) > 0)
      : [],
  );
  const attentionRestTasks = createMemo(() =>
    groupReading()
      ? (laneTasks().get("attention") ?? []).filter((task) => requestCount(task) === 0)
      : [],
  );
  const narrowGroups = createMemo<ReadingGroup[]>(() => {
    if (!groupReading() || !stacked()) return [];
    const directIds = new Set(directTasks().map((task) => task.task));
    const groups: ReadingGroup[] = [];
    if (directTasks().length > 0) groups.push({ key: "direct", items: directTasks() });
    for (const lane of STACKED_ORDER) {
      const items = (laneTasks().get(lane) ?? []).filter((task) => !directIds.has(task.task));
      if (items.length > 0) groups.push({ key: lane, items });
    }
    return groups;
  });
  const laneGroups = createMemo<ReadingGroup[]>(() => {
    if (!stacked()) {
      return BOARD_TASK_LANES.map((lane) => ({
        key: lane,
        items: laneTasks().get(lane) ?? [],
      }));
    }
    if (groupReading()) return narrowGroups();
    return STACKED_ORDER.filter((lane) => (laneTasks().get(lane)?.length ?? 0) > 0).map((lane) => ({
      key: lane,
      items: laneTasks().get(lane) ?? [],
    }));
  });
  // Wide Group columns keep their four physical lanes, but the jump menu names
  // the two attention segments separately when both exist.
  const wideReadingGroups = createMemo<ReadingGroup[]>(() => {
    if (!groupReading() || stacked()) return [];
    const groups: ReadingGroup[] = [];
    for (const lane of BOARD_TASK_LANES) {
      if (lane === "attention") {
        if (directTasks().length > 0) {
          groups.push({ key: "direct", items: directTasks() });
        }
        if (attentionRestTasks().length > 0) {
          groups.push({ key: "attention", items: attentionRestTasks() });
        }
        continue;
      }
      const items = laneTasks().get(lane) ?? [];
      if (items.length > 0) groups.push({ key: lane, items });
    }
    return groups;
  });
  const canceled = createMemo(() => laneTasks().get("canceled") ?? []);
  const onlyCanceled = () =>
    visible().length > 0 &&
    visible().every(
      (task) => (groupReading() ? readingLane(task) : effectiveLane(task)) === "canceled",
    );
  const filtered = () => taskFilterActive(props.filter);
  const blankBoard = () => groupReading() && !filtered() && visible().length === 0;

  // Open Canceled work is a reading group too. A closed fold has no geometry
  // and no jump row; only-canceled lists keep their summary as the sole title.
  const readingGroups = createMemo<ReadingLane[]>(() => [
    ...(groupReading() && !stacked() ? wideReadingGroups() : laneGroups())
      .filter((group) => group.items.length > 0)
      .map((group) => group.key),
    ...(canceledOpen() && canceled().length > 0 ? (["canceled"] as const) : []),
  ]);
  const currentBarVisible = () =>
    stacked() && (groupReading() ? !blankBoard() : visible().length > 0 && !onlyCanceled());
  const currentLane = () => {
    if (!currentBarVisible()) return null;
    const list = readingGroups();
    if (list.length === 0) return null;
    const active = current();
    const selected = active !== null && list.includes(active) ? active : (list[0] ?? null);
    if (groupReading() && onlyCanceled()) return null;
    return selected;
  };
  const jumpable = () =>
    groupReading()
      ? (stacked() ? currentLane() !== null : true) &&
        readingGroups().length > 0 &&
        (readingGroups().length > 1 || props.onLoadArchived !== undefined)
      : currentBarVisible() && currentLane() !== null && readingGroups().length > 1;
  // When the Group Board has no visible group menu trigger but archive access
  // exists, the bar carries one quiet text entry instead of a triggerless menu.
  const archiveFallbackVisible = () =>
    groupReading() && props.onLoadArchived !== undefined && visible().length > 0 && !jumpable();

  function groupItems(lane: ReadingLane): TaskView[] {
    if (lane === "canceled") return canceled();
    if (lane === "direct") return directTasks();
    if (groupReading() && stacked()) {
      return narrowGroups().find((group) => group.key === lane)?.items ?? [];
    }
    return laneTasks().get(lane) ?? [];
  }

  function groupElement(lane: ReadingLane): HTMLElement | undefined {
    if (lane === "canceled") {
      return root?.querySelector<HTMLElement>(".board-lanes__canceled") ?? undefined;
    }
    if (groupReading() && !stacked() && (lane === "direct" || lane === "attention")) {
      return root?.querySelector<HTMLElement>(`#board-lane-${lane}`) ?? undefined;
    }
    return laneElements.get(lane);
  }

  function firstTaskIn(lane: ReadingLane): HTMLElement | undefined {
    if (lane === "canceled") {
      return root?.querySelector<HTMLElement>(".board-lanes__canceled [data-task]") ?? undefined;
    }
    if (groupReading() && !stacked() && (lane === "direct" || lane === "attention")) {
      return (
        root?.querySelector<HTMLElement>(`[data-reading-group="${lane}"] [data-task]`) ?? undefined
      );
    }
    const section =
      laneElements.get(lane) ??
      (lane === "direct" ? root?.querySelector<HTMLElement>('[data-lane="direct"]') : undefined);
    return section?.querySelector<HTMLElement>("[data-task]") ?? undefined;
  }

  function readingLineOf(element: HTMLElement): number {
    const margin = Number.parseFloat(window.getComputedStyle(element).scrollMarginTop);
    return Number.isFinite(margin) && margin > 0 ? margin : READING_LINE_FALLBACK;
  }

  // Geometry only chooses the current group. It never writes a transform or
  // any other style: the browser owns the sticky bar and native smooth scroll.
  function computeCurrent(): void {
    if (!root?.isConnected) return;
    const list = readingGroups();
    if (!currentBarVisible() || list.length === 0) {
      setCurrent(null);
      return;
    }
    const hostRect = scrollHost instanceof HTMLElement ? scrollHost.getBoundingClientRect() : null;
    const hostTop = hostRect?.top ?? 0;
    const entries: LaneGeometry[] = [];
    let readingLine = READING_LINE_FALLBACK;
    for (const lane of list) {
      const element = groupElement(lane);
      if (!element) continue;
      if (entries.length === 0) readingLine = readingLineOf(element);
      const rect = element.getBoundingClientRect();
      entries.push({ lane, top: rect.top - hostTop, bottom: rect.bottom - hostTop });
    }
    if (entries.length === 0) {
      setCurrent(list[0] ?? null);
      return;
    }
    // A test DOM without layout reports every rect as zero; the first group is
    // then the honest fallback until a real measurement supplies positions.
    const laidOut =
      entries.some((entry) => entry.top !== 0 || entry.bottom !== 0) ||
      (hostRect !== null && hostRect.height > 0);
    if (!laidOut) {
      setCurrent(list[0] ?? null);
      return;
    }
    let selected = list[0] ?? null;
    for (const entry of entries) {
      if (entry.top <= readingLine + 0.5) selected = entry.lane;
    }
    const last = entries[entries.length - 1];
    const viewportHeight =
      hostRect?.height ??
      (scrollHost instanceof HTMLElement
        ? scrollHost.clientHeight
        : window.innerHeight || document.documentElement.clientHeight);
    if (
      atScrollEnd(scrollHost) &&
      last !== undefined &&
      last.bottom > readingLine + 0.5 &&
      last.top < viewportHeight + 0.5
    ) {
      selected = last.lane;
    }
    setCurrent(selected);
  }

  function measure(): void {
    if (!root?.isConnected) return;
    const nextWidth = root.getBoundingClientRect().width ?? 0;
    setWidth(nextWidth);
    computeCurrent();
  }

  function scheduleMeasure(): void {
    if (frame !== 0) return;
    frame = nextFrame(() => {
      frame = 0;
      measure();
    });
  }

  // Lane geometry, card heights, and the measured width all move when the
  // visible set, font, or layout changes; re-measure after each change.
  createEffect(
    () => ({
      groups: readingGroups(),
      stacked: stacked(),
      visible: visible().length,
    }),
    () => scheduleMeasure(),
  );

  // A wide layout, a filtered empty state, and a canceled-only list have no
  // jump control, so an open menu cannot stay anchored to a removed trigger.
  createEffect(
    () => jumpable(),
    (available) => {
      if (!available) setJumpOpen(false);
    },
  );
  createEffect(
    () => stacked(),
    () => {
      if (groupReading()) setJumpOpen(false);
    },
  );

  // If filtering or a layout change removes the focused bar/menu, keep the
  // keyboard in the visible list. Initial mounting never takes focus.
  createEffect(
    () => ({
      bar: currentBarVisible(),
      jumpable: jumpable(),
      onlyCanceled: onlyCanceled(),
      empty: visible().length === 0,
      stacked: stacked(),
      canceledOpen: canceledOpen(),
    }),
    () => {
      queueMicrotask(() => {
        if (!root?.isConnected || !focusInLanes || (groupReading() && showArchived())) return;
        const active = root.ownerDocument.activeElement;
        if (active !== null && active !== root.ownerDocument.body) return;
        const canceledElement = root.querySelector<HTMLDetailsElement>(".board-lanes__canceled");
        const summary = canceledElement?.querySelector<HTMLElement>("summary");
        if (summary?.isConnected && (onlyCanceled() || canceledElement?.open === true)) {
          summary.focus({ preventScroll: true });
        } else {
          root.focus({ preventScroll: true });
        }
      });
    },
  );

  createEffect(
    () => [props.onArchiveViewChange, showArchived()] as const,
    ([notify, shown]) => {
      notify?.(shown);
    },
  );

  function openArchived(
    opener?: HTMLElement,
    kind?: "jump" | "archive-link" | "empty-archive",
  ): void {
    if (groupReading()) {
      archiveReturnTarget = opener;
      archiveReturnKind = kind;
      archiveFocusAction = "enter";
    }
    setShowArchived(true);
  }

  function closeArchived(): void {
    if (groupReading()) archiveFocusAction = "return";
    setShowArchived(false);
  }

  function resolveArchiveReturnTarget(): HTMLElement | undefined {
    const original = archiveReturnTarget;
    const kind = archiveReturnKind;
    archiveReturnTarget = undefined;
    archiveReturnKind = undefined;
    if (original?.isConnected) return original;
    const byKind =
      kind === "jump"
        ? root?.querySelector<HTMLElement>(".board-lanes__jump-control")
        : kind === "archive-link"
          ? root?.querySelector<HTMLElement>(".board-lanes__archive-link")
          : kind === "empty-archive"
            ? root?.querySelector<HTMLElement>(".board-lanes__empty-archive")
            : undefined;
    if (byKind?.isConnected) return byKind;
    const fallback = props.archiveReturnFallback?.();
    if (fallback?.isConnected) return fallback;
    return undefined;
  }

  function nearestScrollHost(target: HTMLElement): HTMLElement | null {
    for (let parent = target.parentElement; parent !== null; parent = parent.parentElement) {
      const style = getComputedStyle(parent);
      if (/(auto|scroll|overlay)/.test(`${style.overflowX} ${style.overflowY}`)) return parent;
    }
    return null;
  }

  function revealFocusedRow(target: HTMLElement): void {
    const host = nearestScrollHost(target);
    if (host === null) return;
    const rect = target.getBoundingClientRect();
    const box = host.getBoundingClientRect();
    const margin = 4;
    const tall = rect.height > box.height - margin * 2;
    if (
      !tall &&
      rect.top >= box.top + margin &&
      rect.bottom <= box.bottom - margin &&
      rect.left >= box.left - 0.5 &&
      rect.right <= box.right + 0.5
    ) {
      return;
    }
    if (typeof target.scrollIntoView === "function") {
      target.scrollIntoView({
        block: tall ? "start" : "nearest",
        inline: "nearest",
      });
    }
    const after = target.getBoundingClientRect();
    const bounds = host.getBoundingClientRect();
    if (tall) {
      host.scrollTop += after.top - (bounds.top + margin);
    } else if (after.top < bounds.top + margin) {
      host.scrollTop -= bounds.top + margin - after.top;
    } else if (after.bottom > bounds.bottom - margin) {
      host.scrollTop += after.bottom - (bounds.bottom - margin);
    }
  }

  // The Group Board moves focus into Archived and back only for its own
  // explicit enter/return actions, and never when focus has already left the
  // board or a container change reset the view. Standalone Boards keep their
  // baseline focus behavior.
  createEffect(
    () => showArchived(),
    (shown, previous) => {
      if (previous === undefined) return;
      if (!groupReading()) return;
      const action = archiveFocusAction;
      if (action === "none") return;
      queueMicrotask(() => {
        if (!root?.isConnected || untrack(showArchived) !== shown) return;
        if (action !== archiveFocusAction) return;
        archiveFocusAction = "none";
        const active = root.ownerDocument.activeElement;
        if (active !== null && active !== root.ownerDocument.body && !root.contains(active)) {
          return;
        }
        if (shown) {
          root
            .querySelector<HTMLElement>(".board-lanes__archived-head button")
            ?.focus({ preventScroll: true });
          return;
        }
        const target = resolveArchiveReturnTarget();
        if (target?.isConnected) {
          target.focus({ preventScroll: true });
        } else {
          root.focus({ preventScroll: true });
        }
      });
    },
  );

  function titleOf(task: TaskView): string {
    // An explicit Task title wins, then its Thread preview; the internal Task
    // ID is never shown.
    const viewerIsAdmin =
      props.account !== undefined &&
      (props.account.role === "owner" || props.account.role === "admin");
    return taskDisplayTitle(task, props.titles, t("boards.task.untitled"), viewerIsAdmin);
  }

  function botOf(id: string): { name: string; picture: BotPicture | null } | null {
    const known = props.bots.find((bot) => bot.id === id);
    if (known)
      return { name: botDisplayName(known, props.bots, []), picture: known.picture ?? null };
    const deleted = props.deletedBots?.find((bot) => bot.bot === id);
    if (deleted) return { name: t("group.botDeleted", { name: deleted.name }), picture: null };
    return null;
  }

  function reasonFor(task: TaskView): TaskReason | null {
    switch (task.state) {
      case "draft": {
        if (props.activeDraftRunOf?.(task) === true) {
          return {
            text: t("boards.task.draftWorking"),
            tone: "draft",
            icon: "message",
          };
        }
        const replies = props.threadReplyCountOf?.(task) ?? 0;
        return {
          text:
            replies > 0
              ? t("boards.task.draftReplies", { count: replies })
              : t("boards.task.draft"),
          tone: "draft",
          icon: "message",
        };
      }
      case "ready":
        return { text: t("boards.task.ready"), tone: "ready", icon: null };
      case "waiting": {
        const open = openNeeds(task, byTask());
        const unknown = unknownNeeds(task, byTask());
        const [only] = open;
        if (open.length === 1 && unknown === 0 && only !== undefined) {
          return {
            text: t("boards.task.waitingOne", { title: titleOf(only) }),
            tone: "waiting",
            icon: "clock",
          };
        }
        const count = open.length + unknown;
        return {
          text:
            count > 1
              ? t("boards.task.waitingMany", { count })
              : groupReading()
                ? t("group.reading.prerequisite")
                : t("boards.task.waiting"),
          tone: "waiting",
          icon: "clock",
        };
      }
      case "blocked":
        return {
          text: task.state_reason?.trim() || t("boards.task.blocked"),
          tone: "blocked",
          icon: "message",
        };
      case "paused":
        return {
          text: t("task.state.paused"),
          tone: "blocked",
          icon: "pause",
        };
      case "failed":
        return {
          text: task.state_reason?.trim() || t("boards.task.failed"),
          tone: "failed",
          icon: "alert",
        };
      case "claimed":
      case "in_progress": {
        if (requestCount(task) > 0) return null;
        const live =
          props.liveOf !== undefined
            ? props.liveOf(task)
            : ({
                activity: task.active_run !== null ? "running" : "idle",
              } satisfies TaskLiveInfo);
        if (live === null || live.activity === "running" || live.activity === "waiting") {
          return null;
        }
        if (live.activity === "failed") {
          return { text: t("boards.task.failed"), tone: "failed", icon: "alert" };
        }
        if (!isLiveInfoNotRunning(task, live, now())) return null;
        const age = taskStalledAge(live.lastActivity, now(), locale());
        return {
          text: age ? t("boards.task.notRunningAt", { time: age }) : t("boards.task.notRunning"),
          tone: "in_progress",
          icon: "clock",
        };
      }
      default:
        return null;
    }
  }

  // The chip an answerable request shows: a Question, Credential, or takeover
  // waits for a reply; an Approval waits for approval. Several requests on one
  // Task keep the first request's kind and count every item. A single
  // Question already reads as its own summary, so it needs no generic chip;
  // an Approval, another kind, or any count still gets its distinct mark.
  function requestChipLabel(items: TaskRequestItem[]): string {
    const approval = items[0]?.kind === "approval";
    if (items.length > 1) {
      return approval
        ? t("boards.task.waitingApprovalMany", { count: items.length })
        : t("boards.task.waitingResponseMany", { count: items.length });
    }
    return approval ? t("boards.task.waitingApproval") : t("boards.task.waitingResponse");
  }

  function requestSummary(task: TaskView): string | null {
    const summary = itemsFor(task)
      .find((item) => item.summary.trim() !== "")
      ?.summary.trim();
    return summary === undefined ? null : summary;
  }

  function sourceFor(task: TaskView): BoardTaskSource | null {
    return props.sourceOf?.(task) ?? null;
  }

  const menuReady = () =>
    props.account !== undefined &&
    props.commands !== undefined &&
    props.permissionsOf !== undefined;

  function permissionsFor(task: TaskView): TaskPermissions | null {
    if (!menuReady()) return null;
    return props.permissionsOf?.(task) ?? null;
  }

  function sourceMenuFor(task: TaskView): TaskMenuSource | null {
    if (props.showOpenSource !== true || props.onOpenSource === undefined) return null;
    if (props.canOpenSource !== undefined && !props.canOpenSource(task)) return null;
    const source = sourceFor(task);
    if (source === null) return null;
    return {
      kind: source.icon === "users" ? "group" : "board",
      onOpen: (opened) => props.onOpenSource?.(opened),
    };
  }

  function menuActionCount(task: TaskView): number {
    return taskMenuActionCount({
      permissions: permissionsFor(task),
      state: task.state,
      canOpen: true,
      canEdit: props.onEdit !== undefined,
      hasSource: sourceMenuFor(task) !== null,
      canReadHistory: false,
      hasCoding: false,
    });
  }

  // A menu with fewer than two actions never replaces the card's own click or
  // the browser's native menu.
  const menuAvailable = (task: TaskView) => menuReady() && menuActionCount(task) >= 2;

  const archivedList = () => props.archivedTasks ?? [];
  const archivedReady = () =>
    props.archivedTasksLoaded ??
    (props.archivedTasks !== undefined || props.onLoadArchived === undefined);
  createEffect(
    () => showArchived(),
    (shown) => {
      if (shown) untrack(() => props.onLoadArchived?.());
    },
  );

  const completedActive = createMemo(() =>
    props.tasks.filter((task) => task.state === "completed"),
  );
  function canManageCompleted(): boolean {
    if (!menuReady() || !props.onArchiveCompleted) return false;
    return completedActive().some((task) => {
      const permissions = permissionsFor(task);
      return permissions?.canManage === true && permissions.archived !== true;
    });
  }

  async function runArchiveCompleted(): Promise<void> {
    if (archiveBusy() || !props.onArchiveCompleted) return;
    setArchiveBusy(true);
    setActionError(null);
    setConfirmError(null);
    try {
      await props.onArchiveCompleted();
      setConfirmArchiveCompleted(false);
    } catch (reason) {
      const message = messageFor(reason);
      if (confirmArchiveCompleted()) setConfirmError(message);
      else setActionError(message);
    } finally {
      setArchiveBusy(false);
    }
  }

  function requestArchiveCompleted(): void {
    if (archiveBusy() || !props.onArchiveCompleted) return;
    if (completedActive().length > 1) {
      setConfirmError(null);
      setConfirmArchiveCompleted(true);
      return;
    }
    void runArchiveCompleted();
  }

  async function restoreArchived(task: TaskView): Promise<void> {
    const commands = props.commands;
    if (archiveBusy() || commands === undefined) return;
    const scrollHost = root !== undefined ? nearestScrollHost(root) : null;
    const previousScrollTop = scrollHost?.scrollTop ?? null;
    const restoredIndex = archivedList().findIndex((item) => item.task === task.task);
    const keepFocus = groupReading() && root?.contains(document.activeElement) === true;
    setArchiveBusy(true);
    setActionError(null);
    try {
      await commands.command("task_archive", { task: task.task, archived: false });
      props.onTaskChanged?.(task);
      await props.onLoadArchived?.(true);
      if (keepFocus) {
        queueMicrotask(() => {
          if (!root?.isConnected || !showArchived()) return;
          const active = document.activeElement;
          if (active !== null && active !== document.body && active.isConnected) return;
          if (scrollHost?.isConnected && previousScrollTop !== null) {
            scrollHost.scrollTop = previousScrollTop;
          }
          const rows = [...root.querySelectorAll<HTMLButtonElement>(".board-lanes__archived-open")];
          const next = rows[Math.min(Math.max(restoredIndex, 0), rows.length - 1)];
          if (next !== undefined) {
            next.focus({ preventScroll: true });
            revealFocusedRow(next);
            return;
          }
          root
            .querySelector<HTMLButtonElement>(".board-lanes__archived-head button")
            ?.focus({ preventScroll: true });
        });
      }
    } catch (reason) {
      setActionError(messageFor(reason));
    } finally {
      setArchiveBusy(false);
    }
  }

  async function retryArchived(): Promise<void> {
    const retryButton = root?.querySelector<HTMLButtonElement>(
      ".board-lanes__banner .banner__retry",
    );
    const keepFocus =
      groupReading() &&
      retryButton !== undefined &&
      retryButton !== null &&
      document.activeElement === retryButton;
    try {
      await props.onLoadArchived?.(true);
    } catch {
      // The page reports a failed read through archivedTasksError.
    } finally {
      if (keepFocus) {
        queueMicrotask(() => {
          if (!root?.isConnected || !showArchived()) return;
          const active = document.activeElement;
          if (active !== null && active !== document.body && active.isConnected) return;
          const first = root.querySelector<HTMLButtonElement>(".board-lanes__archived-open");
          if (first !== null) {
            first.focus({ preventScroll: true });
            revealFocusedRow(first);
            return;
          }
          root
            .querySelector<HTMLButtonElement>(".board-lanes__archived-head button")
            ?.focus({ preventScroll: true });
        });
      }
    }
  }

  function doneOrdered(items: TaskView[]): TaskView[] {
    return [...items].sort((left, right) =>
      compareSeq(String(right.changed_seq ?? ""), String(left.changed_seq ?? "")),
    );
  }

  function visibleLaneItems(lane: ReadingLane): TaskView[] {
    const items = groupItems(lane);
    if (lane !== "done") return items;
    const orderedDone = doneOrdered(items);
    if (orderedDone.length <= 10 || doneExpanded()) return orderedDone;
    return orderedDone.slice(0, 10);
  }

  function doneRemaining(lane: ReadingLane): number {
    if (lane !== "done" || doneExpanded()) return 0;
    const total = groupItems(lane).length;
    return total > 10 ? total - 10 : 0;
  }

  function archivedStateLabel(task: TaskView): string {
    return t(`task.state.${task.state}` as MessageKey);
  }

  const menuTask = createMemo(() => {
    const target = menuTarget();
    return target === null ? null : (byTask().get(target.taskId) ?? null);
  });

  // A Task deleted or removed from the lanes while its menu is open closes the
  // menu instead of leaving a dead anchor and stale task actions on screen.
  createEffect(
    () => menuOpen() && menuTask() === null,
    (orphaned) => {
      if (orphaned) setMenuOpen(false);
    },
  );

  function openCardMenu(
    task: TaskView,
    anchor: HTMLElement,
    point: { x: number; y: number } | null,
  ): boolean {
    const commands = props.commands;
    if (!menuAvailable(task) || commands === undefined) return false;
    setActionError(null);
    setMenuTarget({ taskId: task.task, anchor, point, commands });
    setMenuOpen(true);
    return true;
  }

  function closeCardMenu(): void {
    setMenuOpen(false);
  }

  function clearFilters() {
    props.onFilterChange(noTaskFilter());
    props.onFilterCleared?.();
  }

  // A card that left the lanes cannot take focus back; the list does instead.
  createEffect(
    () => props.restoreFocus ?? null,
    (wanted) => {
      if (wanted === null) {
        lastRestored = null;
        return;
      }
      if (wanted === lastRestored) return;
      lastRestored = wanted;
      pendingFocus = wanted;
      queueMicrotask(() => {
        if (!root?.isConnected) return;
        if (groupReading() && scrollHost instanceof HTMLElement) {
          scrollHost.scrollTop = savedScrollTop;
        }
        const cards = [...root.querySelectorAll<HTMLButtonElement>("[data-task]")];
        const visibleCard = (card: HTMLButtonElement | undefined) =>
          card !== undefined && card.closest("details")?.open !== false ? card : undefined;
        let card = visibleCard(
          cards.find((known) => known.dataset.task === wanted || known.dataset.threadId === wanted),
        );
        if (card === undefined && groupReading()) {
          const order =
            lastOpenOrder.length > 0
              ? lastOpenOrder
              : cards.map((known) => ({
                  task: known.dataset.task ?? "",
                  thread: known.dataset.threadId ?? "",
                }));
          const index = order.findIndex(
            (known) => known.task === wanted || known.thread === wanted,
          );
          if (index >= 0) {
            for (let offset = 1; offset < order.length; offset += 1) {
              const before = order[index - offset];
              const after = order[index + offset];
              const found =
                (before !== undefined
                  ? visibleCard(
                      cards.find(
                        (known) =>
                          known.dataset.task === before.task ||
                          (before.thread !== "" && known.dataset.threadId === before.thread),
                      ),
                    )
                  : undefined) ??
                (after !== undefined
                  ? visibleCard(
                      cards.find(
                        (known) =>
                          known.dataset.task === after.task ||
                          (after.thread !== "" && known.dataset.threadId === after.thread),
                      ),
                    )
                  : undefined);
              if (found) {
                card = found;
                break;
              }
            }
          }
        }
        // A Task that left the lanes, or moved into the folded Canceled
        // section, cannot take focus back: the list itself is the available
        // entry then, not an unrelated neighbour.
        const target = card ?? root;
        if (groupReading()) target.focus({ preventScroll: true });
        else target.focus();
        props.onFocusRestored?.();
      });
    },
  );

  // A quiet refresh can move the Task the reader came back to (into the folded
  // Canceled section, or out of the Board) after focus landed. If focus fell
  // back to the page because that card was replaced, put it back on the card
  // when it is still visible, otherwise on the list.
  createEffect(
    () => props.tasks,
    (_tasks, previous) => {
      if (previous === undefined || pendingFocus === null) return;
      const wanted = pendingFocus;
      pendingFocus = null;
      queueMicrotask(() => {
        if (!root?.isConnected) return;
        const active = document.activeElement;
        if (active !== document.body && active !== root) return;
        const cards = [...root.querySelectorAll<HTMLButtonElement>("[data-task]")];
        const card = cards.find(
          (known) => known.dataset.task === wanted || known.dataset.threadId === wanted,
        );
        const collapsed = card?.closest("details")?.open === false;
        if (card !== undefined && !collapsed) card.focus({ preventScroll: true });
        else root.focus({ preventScroll: true });
      });
    },
  );

  // The folded Canceled section opens automatically when the visible set
  // becomes canceled-only (including the first time), then leaves a manual
  // open or closed choice alone through ordinary refreshes and visible-set
  // changes that do not re-enter that condition. With no canceled Task left
  // there is nothing to keep open.
  function canceledFoldState(): "none" | "only" | "mixed" {
    if (canceled().length === 0) return "none";
    return onlyCanceled() ? "only" : "mixed";
  }

  createEffect(
    () => canceledFoldState(),
    (state, previous) => {
      if (state === "none") {
        setCanceledOpen(false);
        return;
      }
      if (state === "only" && previous !== "only") {
        setCanceledOpen(true);
      }
    },
  );

  function count(lane: ReadingLane): number {
    if (lane === "direct") return directTasks().length;
    if (lane === "canceled") return canceled().length;
    if (groupReading() && stacked()) {
      return narrowGroups().find((group) => group.key === lane)?.items.length ?? 0;
    }
    if (groupReading() && lane === "attention") {
      return (laneTasks().get("attention") ?? []).filter((task) => requestCount(task) === 0).length;
    }
    return laneTasks().get(lane)?.length ?? 0;
  }

  function laneLabel(lane: ReadingLane): string {
    if (lane === "direct") return t("group.directory.waiting");
    if (lane === "canceled") return t("boards.lane.canceled");
    return t(LANE_LABELS[lane]);
  }

  const staticBarCanceled = () => groupReading() && (onlyCanceled() || current() === "canceled");
  const staticBarLabel = () =>
    staticBarCanceled() ? t("boards.lane.canceled") : t("group.reading.tasks");
  const staticBarCount = () =>
    staticBarCanceled()
      ? canceled().length
      : visible().filter((task) => readingLane(task) !== "canceled").length;

  const sparse = () =>
    !groupReading() &&
    props.tasks.length > 0 &&
    props.tasks.every((task) => effectiveLane(task) === "todo") &&
    !stacked();

  // Native scrolling owns the motion and any reader interruption. MenuPanel
  // has already returned focus to the one persistent trigger before this runs.
  function jumpTo(lane: ReadingLane): void {
    if (!jumpable() || !readingGroups().includes(lane)) return;
    const wasFolded = groupReading() && stacked() && folded()[lane] === true;
    if (wasFolded) setFolded((current) => ({ ...current, [lane]: false }));
    const scroll = () => {
      const element = groupElement(lane);
      if (!element?.isConnected || count(lane) === 0) return;
      element.scrollIntoView?.({
        block: "start",
        behavior: reducedMotion() ? "auto" : "smooth",
      });
      if (groupReading()) firstTaskIn(lane)?.focus({ preventScroll: true });
    };
    setJumpOpen(false);
    if (wasFolded) queueMicrotask(scroll);
    else scroll();
  }

  // One Task's Bot: the one working it, then the assignment; an ID this page
  // cannot resolve says so instead of showing the internal ID.
  function TaskPerson(props: { task: TaskView; plain?: boolean }) {
    return (
      <span class="board-lanes__person">
        <Show when={taskExecutor(props.task)} fallback={<span>{t("task.unassigned")}</span>}>
          {(id) => (
            <Show when={botOf(id())} fallback={<span>{t("boards.task.botUnavailable")}</span>}>
              {(bot) => (
                <>
                  <Show when={!props.plain}>
                    <BotAvatar name={bot().name} picture={bot().picture} size="sm" />
                  </Show>
                  <span>{bot().name}</span>
                </>
              )}
            </Show>
          )}
        </Show>
      </span>
    );
  }

  // The Group Board's reading cards answer one question per lane: what needs a
  // decision, what is in flight, and what waits or finished. These helpers keep
  // the text, accessible name, and visual hierarchy derived from one source.
  type DoingCueKind = "working" | "not-running" | "failed";

  function isGroupCompactLane(lane: ReadingLane): boolean {
    return lane === "todo" || lane === "done" || lane === "canceled";
  }

  function requestVerbText(item: TaskRequestItem): string {
    switch (item.kind) {
      case "question":
        return t("group.board.replyShort");
      case "approval":
        return t("group.board.approvalShort");
      case "credential":
        return t("group.waiting.credential");
      case "control_request":
        return t("group.waiting.controlRequest");
    }
  }

  function requestCueIcon(item: TaskRequestItem): IconName {
    return item.kind === "approval" ? "shield" : "message";
  }

  function requestCountsText(items: TaskRequestItem[]): string {
    const replies = items.filter((item) => item.kind === "question").length;
    const approvals = items.filter((item) => item.kind === "approval").length;
    if (replies + approvals !== items.length) {
      return t("group.waiting.many", { count: items.length });
    }
    const replyText = replies > 0 ? t("group.board.replyCount", { count: replies }) : "";
    const approvalText = approvals > 0 ? t("group.board.approvalCount", { count: approvals }) : "";
    if (replyText !== "" && approvalText !== "") {
      return t("group.board.mixedRequests", {
        replies: replyText,
        approvals: approvalText,
      });
    }
    return replyText || approvalText;
  }

  function impactText(count: number): string {
    return count === 1
      ? t("group.board.impact.one", { count })
      : t("group.board.impact.other", { count });
  }

  function attentionCue(task: TaskView): { kind: "failed" | "blocked" | "paused"; text: string } {
    if (task.state === "failed") return { kind: "failed", text: t("chat.failed") };
    if (task.state === "paused") return { kind: "paused", text: t("task.state.paused") };
    return { kind: "blocked", text: t("group.directory.taskBlocked") };
  }

  function doingCue(task: TaskView): {
    kind: DoingCueKind;
    text: string | null;
    missingSignal: boolean;
  } {
    const live =
      props.liveOf !== undefined
        ? props.liveOf(task)
        : ({
            activity: task.active_run !== null ? "running" : "idle",
          } satisfies TaskLiveInfo);
    if (live === null) return { kind: "working", text: null, missingSignal: true };
    if (live.activity === "running") {
      return {
        kind: "working",
        text: t("group.directory.working"),
        missingSignal: false,
      };
    }
    if (live.activity === "failed") {
      return { kind: "failed", text: t("chat.failed"), missingSignal: false };
    }
    if (live.activity === "idle" && isLiveInfoNotRunning(task, live, now())) {
      return {
        kind: "not-running",
        text: t("boards.task.notRunning"),
        missingSignal: false,
      };
    }
    return { kind: "working", text: null, missingSignal: false };
  }

  function progressSummaryOf(task: TaskView): WorkPlanSummary | null {
    return props.workPlanOf !== undefined
      ? props.workPlanOf(task)
      : (task.work_plan_summary ?? null);
  }

  function progressStateOf(task: TaskView): WorkProgressState {
    const live = props.liveOf !== undefined ? props.liveOf(task) : null;
    return workProgressStateOf({
      surface: "task",
      taskState: task.state,
      archived: task.archived_at != null,
      chatStatus:
        live?.activity === "waiting"
          ? "waiting"
          : live?.activity === "failed"
            ? "failed"
            : live?.activity === "running"
              ? "working"
              : undefined,
      activeRun: task.active_run !== null || live?.activity === "running",
    });
  }

  function progressVisibleOf(task: TaskView): boolean {
    const summary = progressSummaryOf(task);
    return (
      summary !== null &&
      workProgressEntryVisible({
        summary,
        state: progressStateOf(task),
        terminal: task.archived_at != null || isTerminalTaskState(task.state),
      })
    );
  }

  const ProgressRow = (row: { task: TaskView }) => (
    <Show when={progressSummaryOf(row.task)}>
      {(summary) => (
        <Show when={progressVisibleOf(row.task)}>
          <WorkProgressCardRow
            summary={summary()}
            state={progressStateOf(row.task)}
            class="board-lanes__progress"
          />
        </Show>
      )}
    </Show>
  );

  function prerequisiteText(task: TaskView): string | null {
    const opens = openNeeds(task, byTask());
    const unknown = unknownNeeds(task, byTask());
    const [only] = opens;
    if (opens.length === 1 && unknown === 0 && only !== undefined) {
      return t("boards.task.waitingOne", { title: titleOf(only) });
    }
    const count = opens.length + unknown;
    if (count > 1) return t("boards.task.waitingMany", { count });
    if (count === 1) return t("boards.task.waiting");
    return null;
  }

  function createdAgoText(created: string): string | null {
    const at = Date.parse(created);
    if (!Number.isFinite(at)) return null;
    const elapsed = now() - at;
    if (elapsed < 0) return null;
    const minutes = Math.floor(elapsed / 60_000);
    if (minutes < 1) return t("group.board.justCreated");
    if (minutes < 60) {
      return t("group.board.createdAgo", {
        duration: t("chat.processes.conversation.duration.minutes", { minutes }),
      });
    }
    const hours = Math.floor(minutes / 60);
    if (hours < 24) {
      return t("group.board.createdAgo", {
        duration: t("chat.processes.conversation.duration.hours", { hours }),
      });
    }
    const days = Math.floor(hours / 24);
    const duration =
      days === 1
        ? t("group.board.days.one", { count: days })
        : t("group.board.days.other", { count: days });
    return t("group.board.createdAgo", { duration });
  }

  function labelHitsFor(task: TaskView): string[] {
    if (!groupReading() || props.filter.tags.length <= 1) return [];
    return props.filter.tags.filter((tag) => task.tags.includes(tag));
  }

  // A shared attribution row only sits above an in-progress lane whose Tasks
  // are all assigned to the same known Bot, with no conflicting claimant.
  // Request, attention, and completed cards never repeat an executor.
  function sharedOwnerFor(lane: ReadingLane): { name: string; picture: BotPicture | null } | null {
    if (!groupReading() || lane !== "doing") return null;
    const items = groupItems(lane);
    if (items.length <= 1) return null;
    let assignee: string | null = null;
    for (const item of items) {
      if (item.assignee === null) return null;
      if (item.claimed_by !== null && item.claimed_by !== item.assignee) return null;
      if (assignee === null) assignee = item.assignee;
      else if (assignee !== item.assignee) return null;
    }
    if (assignee === null) return null;
    const bot = props.bots.find((candidate) => candidate.id === assignee);
    return bot === undefined ? null : { name: bot.name, picture: bot.picture ?? null };
  }

  function personLabelOf(task: TaskView): string {
    const id = taskExecutor(task);
    if (id === null) return t("task.unassigned");
    return botOf(id)?.name ?? t("boards.task.botUnavailable");
  }

  function groupCardAriaLabel(task: TaskView, lane: ReadingLane): string {
    const items = itemsFor(task);
    const compact = isGroupCompactLane(lane);
    const direct = !compact && items.length > 0;
    const title = titleOf(task);
    const parts: string[] = [direct ? t("group.directory.waiting") : laneLabel(lane)];
    if (compact) {
      parts.push(title);
      if (lane === "todo") {
        const dependency = prerequisiteText(task);
        if (dependency !== null) {
          parts.push(dependency);
        } else {
          parts.push(personLabelOf(task));
          const age = createdAgoText(task.created);
          if (age !== null) parts.push(age);
        }
      }
    } else if (direct) {
      if (items.length === 1) {
        const item = items[0]!;
        parts.push(requestVerbText(item));
        const summary = item.summary.trim();
        if (summary !== "" && summary !== title) parts.push(summary);
        parts.push(title);
      } else {
        parts.push(requestCountsText(items));
        parts.push(title);
      }
    } else if (lane === "attention") {
      const cue = attentionCue(task);
      parts.push(cue.text);
      const reason = task.state_reason?.trim() ?? "";
      if (reason !== "" && reason !== title) parts.push(reason);
      parts.push(title);
      const count = props.dependentsByTask?.[task.task] ?? 0;
      if (count > 0) parts.push(impactText(count));
    } else if (lane === "doing") {
      parts.push(title);
      const cue = doingCue(task);
      if (cue.missingSignal) {
        parts.push(t("group.board.noSignal"));
      } else if (cue.text !== null) parts.push(cue.text);
      parts.push(personLabelOf(task));
    } else {
      parts.push(title);
    }
    const hits = labelHitsFor(task);
    if (hits.length > 0) parts.push(...hits);
    return parts.join(" · ");
  }

  function LaneHeading(props: { lane: ReadingLane }) {
    const laneIcon = (lane: ReadingLane): IconName | undefined => {
      if (lane === "direct") return undefined;
      const icons = groupReading() ? GROUP_LANE_ICONS : LANE_ICONS;
      return icons[lane as BoardTaskLane] ?? undefined;
    };
    return (
      <>
        <Show
          when={props.lane === "direct"}
          fallback={
            <Show when={laneIcon(props.lane)}>{(icon) => <Icon name={icon()} size="sm" />}</Show>
          }
        >
          <span
            class="board-lanes__dot board-lanes__dot--waiting"
            data-reading-dot="direct"
            aria-hidden="true"
          />
        </Show>
        <Show
          when={props.lane === "direct"}
          fallback={<span>{t(LANE_LABELS[props.lane as BoardTaskLane])}</span>}
        >
          <span class="board-lanes__lane-word" aria-hidden="true">
            <span class="board-lanes__direct-long">{t("group.directory.waiting")}</span>
            <span class="board-lanes__direct-short">{t("group.reading.directShort")}</span>
          </span>
        </Show>
        <span class="board-lanes__count" aria-hidden={props.lane === "direct" ? "true" : undefined}>
          {count(props.lane)}
        </span>
      </>
    );
  }

  function GroupReadingCardContent(card: { task: TaskView; lane: ReadingLane; shared: boolean }) {
    const items = () => itemsFor(card.task);
    const compact = () => isGroupCompactLane(card.lane);
    const direct = () => !compact() && items().length > 0;
    const title = () => titleOf(card.task);
    const hits = () => labelHitsFor(card.task);
    const singleRequest = () => (items().length === 1 ? items()[0]! : null);
    const requestSummary = () => {
      const item = singleRequest();
      if (item === null) return null;
      const summary = item.summary.trim();
      return summary !== "" && summary !== title() ? summary : null;
    };
    const attention = () =>
      !compact() && !direct() && card.lane === "attention" ? attentionCue(card.task) : null;
    const attentionReason = () => {
      const reason = card.task.state_reason?.trim() ?? "";
      return reason !== "" && reason !== title() ? reason : null;
    };
    const doing = () =>
      !compact() && !direct() && card.lane === "doing" ? doingCue(card.task) : null;
    const dependency = () => (card.lane === "todo" ? prerequisiteText(card.task) : null);
    const age = () =>
      card.lane === "todo" && dependency() === null ? createdAgoText(card.task.created) : null;
    const impact = () => {
      if (card.lane !== "attention" || direct()) return null;
      const count = props.dependentsByTask?.[card.task.task] ?? 0;
      return count > 0 ? impactText(count) : null;
    };
    return (
      <span class="board-lanes__card-copy">
        <Show when={!compact() && direct()}>
          <Show
            when={singleRequest()}
            fallback={
              <>
                <span class="board-lanes__cue board-lanes__cue--warning">
                  {requestCountsText(items())}
                </span>
                <span class="board-lanes__card-name">{title()}</span>
              </>
            }
          >
            {(item) => (
              <>
                <span class="board-lanes__cue board-lanes__cue--warning">
                  <Icon name={requestCueIcon(item())} size="sm" />
                  <span>{requestVerbText(item())}</span>
                </span>
                <Show
                  when={requestSummary()}
                  fallback={<span class="board-lanes__card-name">{title()}</span>}
                >
                  {(summary) => (
                    <>
                      <span class="board-lanes__preview">{summary()}</span>
                      <span class="board-lanes__card-name board-lanes__card-name--context">
                        {title()}
                      </span>
                    </>
                  )}
                </Show>
              </>
            )}
          </Show>
        </Show>
        <Show when={attention()}>
          {(cue) => (
            <>
              <span
                class={`board-lanes__cue board-lanes__cue--${cue().kind === "paused" ? "warning" : "danger"}`}
              >
                <Icon name={cue().kind === "paused" ? "pause" : "alert"} size="sm" />
                <span>{cue().text}</span>
              </span>
              <Show
                when={attentionReason()}
                fallback={<span class="board-lanes__card-name">{title()}</span>}
              >
                {(reason) => (
                  <>
                    <span class="board-lanes__preview">{reason()}</span>
                    <span class="board-lanes__card-name board-lanes__card-name--context">
                      {title()}
                    </span>
                  </>
                )}
              </Show>
              <Show when={impact()}>
                {(line) => <span class="board-lanes__impact">{line()}</span>}
              </Show>
            </>
          )}
        </Show>
        <Show when={doing()}>
          {(cue) => (
            <>
              <span class="board-lanes__card-name">{title()}</span>
              <Show when={cue().text !== null || !card.shared}>
                <span class="board-lanes__card-meta" data-task-meta>
                  <Show when={cue().text}>
                    {(text) => (
                      <span class={`board-lanes__cue board-lanes__cue--${cue().kind}`}>
                        {text()}
                      </span>
                    )}
                  </Show>
                  <Show when={!card.shared}>
                    <TaskPerson task={card.task} plain />
                  </Show>
                </span>
              </Show>
            </>
          )}
        </Show>
        <Show when={compact()}>
          <Show when={card.lane === "todo"}>
            <span class="board-lanes__card-name">{title()}</span>
            <span class="board-lanes__card-meta" data-task-meta>
              <Show
                when={dependency()}
                fallback={
                  <>
                    <TaskPerson task={card.task} plain />
                    <Show when={age()}>
                      {(text) => <span class="board-lanes__age">{text()}</span>}
                    </Show>
                  </>
                }
              >
                {(text) => <span class="board-lanes__prerequisite">{text()}</span>}
              </Show>
            </span>
          </Show>
          <Show when={card.lane !== "todo"}>
            <span class="board-lanes__card-name">{title()}</span>
          </Show>
        </Show>
        <ProgressRow task={card.task} />
        <Show when={hits().length > 0}>
          <span class="board-lanes__labels">
            <For each={hits().slice(0, 2)}>
              {(tag) => <span class="board-lanes__tag">{tag}</span>}
            </For>
            <Show when={hits().length > 2}>
              <span class="board-lanes__more-tags">
                {t("group.board.moreTags", { count: hits().length - 2 })}
              </span>
            </Show>
          </span>
        </Show>
      </span>
    );
  }

  function Card(card: { task: TaskView; lane: ReadingLane; shared?: boolean }) {
    const dependents = () => props.dependentsByTask?.[card.task.task] ?? 0;
    const requests = () => itemsFor(card.task);
    const reason = () => reasonFor(card.task);
    const menuShown = () => !groupNarrow() && menuAvailable(card.task);
    const singleQuestion = () =>
      requests().length === 1 &&
      requests()[0]?.kind === "question" &&
      requestSummary(card.task) !== null;
    return (
      <div class="board-lanes__card-row">
        <button
          class={`board-lanes__card${
            groupReading()
              ? isGroupCompactLane(card.lane)
                ? " board-lanes__card--compact"
                : " board-lanes__card--decision"
              : ""
          }`}
          type="button"
          data-task={card.task.task}
          data-thread-id={card.task.thread}
          aria-label={groupReading() ? groupCardAriaLabel(card.task, card.lane) : undefined}
          aria-keyshortcuts={menuShown() ? "ContextMenu Shift+F10" : undefined}
          onClick={() => {
            if (groupReading()) {
              savedScrollTop = scrollHost instanceof HTMLElement ? scrollHost.scrollTop : 0;
              lastOpenOrder = [...(root?.querySelectorAll<HTMLButtonElement>("[data-task]") ?? [])]
                .map((known) => ({
                  task: known.dataset.task ?? "",
                  thread: known.dataset.threadId ?? "",
                }))
                .filter((known) => known.task !== "");
            }
            if (menuOpen()) setMenuOpen(false);
            props.onOpen(card.task);
          }}
          onContextMenu={(event) => {
            if (groupNarrow()) return;
            if (shouldYieldToNativeContextMenu(event)) return;
            if (
              !openCardMenu(card.task, event.currentTarget, {
                x: event.clientX,
                y: event.clientY,
              })
            ) {
              return;
            }
            event.preventDefault();
          }}
          onKeyDown={(event) => {
            if (groupNarrow()) return;
            if (!isContextMenuKey(event)) return;
            if (!openCardMenu(card.task, event.currentTarget, null)) return;
            event.preventDefault();
          }}
        >
          <Show
            when={!groupReading()}
            fallback={
              <GroupReadingCardContent
                task={card.task}
                lane={card.lane}
                shared={card.shared === true}
              />
            }
          >
            <span class="board-lanes__card-copy">
              <span class="board-lanes__card-head">
                <span class="board-lanes__card-name">
                  <Show
                    when={requests().length === 0 && props.threadUnreadOf?.(card.task) === true}
                  >
                    <span
                      class="board-lanes__unread-dot"
                      role="img"
                      aria-label={t("boards.task.unread")}
                      data-task-unread="true"
                    />
                  </Show>
                  {titleOf(card.task)}
                </span>
                <Show when={requests().length > 0 && !singleQuestion()}>
                  <Badge
                    tone="accent"
                    class="board-lanes__request"
                    icon={requests()[0]?.kind === "approval" ? "shield" : "message"}
                  >
                    {requestChipLabel(requests())}
                  </Badge>
                </Show>
              </span>
              <Show when={requestSummary(card.task)}>
                {(summary) => (
                  <span class={singleQuestion() ? "board-lanes__question" : undefined}>
                    <Show when={singleQuestion()}>
                      <Icon name="message" size="sm" />
                      <span class="sr-only">{t("boards.task.waitingResponse")}</span>
                    </Show>
                    <span class="board-lanes__preview">{summary()}</span>
                  </span>
                )}
              </Show>
              <Show when={reason() !== null || dependents() > 0}>
                <span class="board-lanes__reasons">
                  <Show when={reason()}>
                    {(reason) => (
                      <Show when={!(requestCount(card.task) > 0 && reason().tone === "blocked")}>
                        <span class={`board-lanes__why board-lanes__why--${reason().tone}`}>
                          <Show when={reason().icon}>
                            {(icon) => <Icon name={icon()} size="sm" />}
                          </Show>
                          <span>{reason().text}</span>
                        </span>
                      </Show>
                    )}
                  </Show>
                  <Show when={dependents() > 0}>
                    <span class="board-lanes__ahead">
                      <Icon name="branch" size="sm" />
                      {t("boards.task.dependents", { count: dependents() })}
                    </span>
                  </Show>
                </span>
              </Show>
              <Show when={props.attachmentOf?.(card.task)}>
                {(attachment) => (
                  <span class="board-lanes__attachment">
                    <Icon name={attachment().icon} size="sm" />
                    <span>{attachment().label}</span>
                  </span>
                )}
              </Show>
              <ProgressRow task={card.task} />
            </span>
            <span class="board-lanes__card-meta" data-task-meta>
              <TaskPerson task={card.task} />
              <Show
                when={props.sourceOf !== undefined}
                fallback={
                  <Show when={card.task.tags.length > 0}>
                    <span class="board-lanes__labels">{card.task.tags.join(" · ")}</span>
                  </Show>
                }
              >
                <Show when={sourceFor(card.task)}>
                  {(source) => (
                    <span class="board-lanes__source">
                      <Icon name={source().icon} size="sm" />
                      <span class="board-lanes__source-name">{source().label}</span>
                    </span>
                  )}
                </Show>
              </Show>
            </span>
          </Show>
        </button>
        <Show when={menuShown()}>
          <IconButton
            icon="more"
            size="sm"
            class="board-lanes__card-more"
            label={t("task.menu.label", { name: titleOf(card.task) })}
            data-task-menu={card.task.task}
            ariaHasPopup="menu"
            ariaExpanded={menuOpen() && menuTarget()?.taskId === card.task.task}
            ariaControls={
              menuOpen() && menuTarget()?.taskId === card.task.task ? cardMenuId : undefined
            }
            onClick={(event) => {
              if (menuOpen() && menuTarget()?.taskId === card.task.task) {
                setMenuOpen(false);
                return;
              }
              openCardMenu(card.task, event.currentTarget, null);
            }}
          />
        </Show>
      </div>
    );
  }

  const emptyState = () => (
    <EmptyState
      class="board-lanes__empty"
      live
      title={
        filtered()
          ? t("task.filter.empty")
          : (props.emptyTitle ??
            (groupReading() ? t("group.reading.noTasks") : t("task.list.empty")))
      }
      description={filtered() ? undefined : props.emptyDescription}
      action={
        <Show
          when={filtered()}
          fallback={
            <Show when={props.onCreateTask || props.onLoadArchived}>
              <Show
                when={groupReading()}
                fallback={
                  <div class="board-lanes__empty-actions">
                    <Show when={props.onLoadArchived}>
                      <Button variant="quiet" onClick={() => openArchived()}>
                        {t("boards.lane.viewArchived")}
                      </Button>
                    </Show>
                    <Show when={props.onCreateTask}>
                      <Button variant="primary" onClick={() => props.onCreateTask?.()}>
                        {t("boards.newTask")}
                      </Button>
                    </Show>
                  </div>
                }
              >
                <div class="board-lanes__empty-actions board-lanes__empty-actions--group">
                  <Show when={props.onCreateTask}>
                    <Button variant="primary" onClick={() => props.onCreateTask?.()}>
                      {t("boards.newTask")}
                    </Button>
                  </Show>
                  <Show when={props.onLoadArchived}>
                    <button
                      type="button"
                      class="board-lanes__archive-link board-lanes__empty-archive"
                      onClick={(event) => openArchived(event.currentTarget, "empty-archive")}
                    >
                      {t("boards.lane.viewArchived")}
                    </button>
                  </Show>
                </div>
              </Show>
            </Show>
          }
        >
          <Button variant="quiet" onClick={clearFilters}>
            {t("task.filter.clear")}
          </Button>
        </Show>
      }
    />
  );

  const archivedView = () => (
    <section class="board-lanes__archived" aria-label={t("boards.lane.archived")}>
      <div class="board-lanes__archived-head">
        <h2>{t("boards.lane.archived")}</h2>
        <Button variant="quiet" size="sm" onClick={() => closeArchived()}>
          {t("boards.lane.backToTasks")}
        </Button>
      </div>
      <Show when={props.archivedTasksError}>
        {(said) => (
          <Banner
            tone="error"
            class="board-lanes__banner"
            retryLabel={t("group.threads.retry")}
            onRetry={() => void retryArchived()}
          >
            {said()}
          </Banner>
        )}
      </Show>
      <Show
        when={!archivedReady() && !props.archivedTasksError && props.archivedTasksLoading !== false}
      >
        <p class="board-lanes__archived-empty" role="status">
          {t("common.loading")}
        </p>
      </Show>
      <Show when={archivedReady() && !props.archivedTasksError && archivedList().length === 0}>
        <p class="board-lanes__archived-empty">{t("boards.lane.archivedEmpty")}</p>
      </Show>
      <Show when={archivedList().length > 0}>
        <ul class="board-lanes__archived-list">
          <For each={archivedList()} keyed={(row) => (groupReading() ? row.task : row)}>
            {(task) => (
              <li class="board-lanes__archived-row">
                <button
                  type="button"
                  class="board-lanes__archived-open"
                  data-archived-task={task().task}
                  onClick={() => props.onOpen(task())}
                >
                  <span class="board-lanes__archived-name">{titleOf(task())}</span>
                  <span class="board-lanes__archived-meta">
                    <span class="board-lanes__archived-state">{archivedStateLabel(task())}</span>
                    <Show when={task().archived_at}>
                      {(at) => (
                        <time datetime={at()}>
                          {t("boards.lane.archivedOn", { date: dateTimeLabel(at()) })}
                        </time>
                      )}
                    </Show>
                  </span>
                </button>
                <Show
                  when={
                    permissionsFor(task())?.canUnarchive === true && props.commands !== undefined
                  }
                >
                  <Button
                    variant="quiet"
                    size="sm"
                    loading={archiveBusy()}
                    disabled={archiveBusy()}
                    onClick={() => void restoreArchived(task())}
                  >
                    {t("boards.lane.restore")}
                  </Button>
                </Show>
              </li>
            )}
          </For>
        </ul>
      </Show>
    </section>
  );

  return (
    <section
      class={`board-lanes${sparse() ? " board-lanes--sparse" : ""}${groupReading() ? " board-lanes--group-reading" : ""}${blankBoard() && !showArchived() ? " board-lanes--empty" : ""}`}
      ref={root}
      tabindex="-1"
      aria-label={t("boards.tab.tasks")}
    >
      <CopyLinkFeedback
        controller={copyLinkFeedback}
        copiedLabel={t("page.link.copied")}
        class="board-lanes__copy-feedback"
      />
      <Show when={actionError()}>
        {(said) => (
          <Banner tone="error" class="board-lanes__banner" onDismiss={() => setActionError(null)}>
            {said()}
          </Banner>
        )}
      </Show>
      <Show when={showArchived() || groupReading() || visible().length > 0} fallback={emptyState()}>
        <div class="board-lanes__reading">
          <Show when={!showArchived()} fallback={archivedView()}>
            <Show when={groupReading() && !stacked()}>
              <Show when={!blankBoard()}>
                <div class="board-lanes__bar" data-group-bar>
                  <span class="board-lanes__bar-title">
                    <span class="board-lanes__bar-label">{t("group.reading.tasks")}</span>
                    <span class="board-lanes__count">
                      {visible().filter((task) => readingLane(task) !== "canceled").length}
                    </span>
                  </span>
                  <div class="board-lanes__actions">
                    <Show when={jumpable()}>
                      <button
                        type="button"
                        class="board-lanes__jump-control"
                        aria-haspopup="menu"
                        aria-expanded={jumpOpen() ? "true" : "false"}
                        aria-label={t("group.reading.jump")}
                        onClick={(event) => {
                          setJumpAnchor(event.currentTarget);
                          setJumpOpen((open) => !open);
                        }}
                      >
                        <Icon name="columns" size="sm" />
                        <span>{t("group.reading.jump")}</span>
                        <Icon name="chevron-down" size="sm" />
                      </button>
                    </Show>
                    <Show when={archiveFallbackVisible()}>
                      <button
                        type="button"
                        class="board-lanes__archive-link"
                        onClick={(event) => openArchived(event.currentTarget, "archive-link")}
                      >
                        {t("boards.lane.viewArchived")}
                      </button>
                    </Show>
                    {props.barActions}
                  </div>
                </div>
              </Show>
            </Show>
            <Show when={currentBarVisible()}>
              <div
                class="board-lanes__current"
                data-current={currentLane() ?? (staticBarCanceled() ? "canceled" : "todo")}
              >
                <Show
                  when={currentLane()}
                  fallback={
                    <Show
                      when={
                        !(groupReading() && onlyCanceled() && props.onLoadArchived !== undefined)
                      }
                    >
                      <span class="board-lanes__lane-heading board-lanes__current-label">
                        <span class="sr-only">
                          {staticBarLabel()} {staticBarCount()}
                        </span>
                        <span class="board-lanes__current-visual" aria-hidden="true">
                          <span>{staticBarLabel()}</span>
                          <span class="board-lanes__count">{staticBarCount()}</span>
                        </span>
                      </span>
                    </Show>
                  }
                >
                  {(lane) => (
                    <Show
                      when={jumpable()}
                      fallback={
                        <span class="board-lanes__lane-heading board-lanes__current-label">
                          <Show when={groupReading()}>
                            <span class="sr-only">
                              {t("group.reading.heading", {
                                label: laneLabel(lane()),
                                count: count(lane()),
                              })}
                            </span>
                          </Show>
                          <span class="board-lanes__current-visual" aria-hidden="true">
                            <LaneHeading lane={lane()} />
                          </span>
                        </span>
                      }
                    >
                      <button
                        type="button"
                        class="board-lanes__jump-control"
                        aria-haspopup="menu"
                        aria-expanded={jumpOpen() ? "true" : "false"}
                        aria-label={
                          groupReading()
                            ? t("group.reading.jumpLabel", {
                                label: laneLabel(lane()),
                                count: count(lane()),
                              })
                            : t("boards.lanes.jumpTo", {
                                lane: laneLabel(lane()),
                                count: count(lane()),
                              })
                        }
                        onClick={(event) => {
                          setJumpAnchor(event.currentTarget);
                          setJumpOpen((open) => !open);
                        }}
                      >
                        <LaneHeading lane={lane()} />
                        <Icon name="chevron-down" size="sm" />
                      </button>
                    </Show>
                  )}
                </Show>
                <Show when={groupReading() && (props.barActions || archiveFallbackVisible())}>
                  <div class="board-lanes__actions">
                    <Show when={archiveFallbackVisible()}>
                      <button
                        type="button"
                        class="board-lanes__archive-link"
                        onClick={(event) => openArchived(event.currentTarget, "archive-link")}
                      >
                        {t("boards.lane.viewArchived")}
                      </button>
                    </Show>
                    {props.barActions}
                  </div>
                </Show>
              </div>
            </Show>
            <Show when={!groupReading() && !showArchived() && props.onLoadArchived}>
              <div class="board-lanes__archive-entry">
                <Button variant="quiet" size="sm" onClick={() => openArchived()}>
                  {t("boards.lane.viewArchived")}
                </Button>
              </div>
            </Show>
            <Show when={groupReading() && props.filterInfo}>{(_info) => props.filterInfo}</Show>
            <Show when={groupReading() && visible().length === 0}>{emptyState()}</Show>
            <Show when={visible().length > 0}>
              <Show when={!onlyCanceled()}>
                <div class="board-lanes__lanes">
                  <For each={laneGroups().map((group) => group.key)}>
                    {(lane, index) => {
                      const attentionSplit = () =>
                        groupReading() && !stacked() && lane === "attention";
                      const foldable = () =>
                        groupReading() && stacked() && lane !== "direct" && index() > 0;
                      const isFolded = () => foldable() && folded()[lane] === true;
                      const sharedOwner = createMemo(() =>
                        groupReading() ? sharedOwnerFor(lane) : null,
                      );
                      const compactStack = () => groupReading() && isGroupCompactLane(lane);
                      const headingId = () =>
                        attentionSplit() && directTasks().length > 0
                          ? "board-lane-direct"
                          : `board-lane-${lane}`;
                      const listId = () => `board-lane-${lane}-list`;
                      onCleanup(() => laneElements.delete(lane));
                      const heading = (targetLane: ReadingLane, id: string, srOnly = false) => (
                        <h2
                          class={`board-lanes__lane-title${targetLane === "direct" ? " board-lanes__lane-title--direct" : ""}${srOnly ? " sr-only" : ""}`}
                          id={id}
                          aria-label={t("group.reading.heading", {
                            label:
                              targetLane === "direct"
                                ? t("group.directory.waiting")
                                : t(LANE_LABELS[targetLane as BoardTaskLane]),
                            count: count(targetLane),
                          })}
                        >
                          <span class="board-lanes__lane-heading">
                            <LaneHeading lane={targetLane} />
                          </span>
                        </h2>
                      );
                      return (
                        <section
                          class="board-lanes__lane"
                          aria-labelledby={headingId()}
                          data-lane={lane}
                          ref={(element) => {
                            laneElements.set(lane, element);
                          }}
                        >
                          <Show
                            when={attentionSplit()}
                            fallback={
                              <>
                                <Show
                                  when={foldable()}
                                  fallback={heading(
                                    lane,
                                    `board-lane-${lane}`,
                                    currentBarVisible() && index() === 0,
                                  )}
                                >
                                  <h2
                                    class={`board-lanes__lane-title${lane === "direct" ? " board-lanes__lane-title--direct" : ""}`}
                                    id={`board-lane-${lane}`}
                                    aria-label={t("group.reading.heading", {
                                      label:
                                        lane === "direct"
                                          ? t("group.directory.waiting")
                                          : t(LANE_LABELS[lane as BoardTaskLane]),
                                      count: count(lane),
                                    })}
                                  >
                                    <button
                                      type="button"
                                      class="board-lanes__lane-fold"
                                      aria-expanded={!isFolded() ? "true" : "false"}
                                      aria-controls={isFolded() ? undefined : listId()}
                                      onClick={() =>
                                        setFolded((current) => ({
                                          ...current,
                                          [lane]: !current[lane],
                                        }))
                                      }
                                    >
                                      <span class="board-lanes__lane-heading">
                                        <LaneHeading lane={lane} />
                                      </span>
                                      <span class="board-lanes__fold-label">
                                        {t(
                                          isFolded()
                                            ? "group.reading.expand"
                                            : "group.reading.collapse",
                                        )}
                                      </span>
                                      <Icon
                                        name={isFolded() ? "chevron-down" : "chevron-up"}
                                        size="sm"
                                      />
                                    </button>
                                  </h2>
                                </Show>
                                <Show when={lane === "done" && canManageCompleted()}>
                                  <div class="board-lanes__lane-actions">
                                    <Button
                                      variant="quiet"
                                      size="sm"
                                      loading={archiveBusy()}
                                      disabled={archiveBusy()}
                                      onClick={requestArchiveCompleted}
                                    >
                                      {t("boards.lane.archiveAll")}
                                    </Button>
                                  </div>
                                </Show>
                                <Show when={!isFolded()}>
                                  <Show when={sharedOwner()}>
                                    {(owner) => (
                                      <div class="board-lanes__shared-owner">
                                        <BotAvatar
                                          name={owner().name}
                                          picture={owner().picture}
                                          size="sm"
                                        />
                                        <span>
                                          {t("group.reading.assignedTo")} {owner().name}
                                        </span>
                                      </div>
                                    )}
                                  </Show>
                                  <ul
                                    class={`board-lanes__stack${compactStack() ? " board-lanes__stack--compact" : ""}`}
                                    id={listId()}
                                  >
                                    <For each={visibleLaneItems(lane)}>
                                      {(task) => (
                                        <li>
                                          <Card
                                            task={task}
                                            lane={lane}
                                            shared={sharedOwner() !== null}
                                          />
                                        </li>
                                      )}
                                    </For>
                                  </ul>
                                  <Show when={lane === "done" && doneRemaining(lane) > 0}>
                                    <button
                                      type="button"
                                      class="board-lanes__done-more"
                                      onClick={() => setDoneExpanded(true)}
                                    >
                                      {t("boards.lane.showMoreDone", {
                                        count: doneRemaining(lane),
                                      })}
                                    </button>
                                  </Show>
                                  <Show
                                    when={
                                      lane === "done" &&
                                      doneExpanded() &&
                                      groupItems(lane).length > 10
                                    }
                                  >
                                    <button
                                      type="button"
                                      class="board-lanes__done-more"
                                      onClick={() => setDoneExpanded(false)}
                                    >
                                      {t("boards.lane.collapseDone")}
                                    </button>
                                  </Show>
                                </Show>
                              </>
                            }
                          >
                            <Show when={directTasks().length > 0}>
                              {heading("direct", "board-lane-direct")}
                              <ul class="board-lanes__stack" data-reading-group="direct">
                                <For each={directTasks()}>
                                  {(task) => (
                                    <li>
                                      <Card task={task} lane="attention" />
                                    </li>
                                  )}
                                </For>
                              </ul>
                            </Show>
                            <Show
                              when={attentionRestTasks().length > 0 || directTasks().length === 0}
                            >
                              {heading("attention", "board-lane-attention")}
                              <ul class="board-lanes__stack" data-reading-group="attention">
                                <For each={attentionRestTasks()}>
                                  {(task) => (
                                    <li>
                                      <Card task={task} lane="attention" />
                                    </li>
                                  )}
                                </For>
                              </ul>
                            </Show>
                          </Show>
                        </section>
                      );
                    }}
                  </For>
                </div>
              </Show>

              <Show when={canceled().length > 0}>
                <Disclosure
                  class="board-lanes__canceled"
                  open={canceledOpen()}
                  onToggle={(open) => setCanceledOpen(open)}
                  summary={
                    <>
                      <span>{t("boards.lane.canceled")}</span>
                      {groupReading() ? " " : null}
                      <span class="board-lanes__count">{canceled().length}</span>
                    </>
                  }
                >
                  <ul
                    class={`board-lanes__stack${groupReading() ? " board-lanes__stack--compact" : ""}`}
                  >
                    <For each={canceled()}>
                      {(task) => (
                        <li>
                          <Card task={task} lane="canceled" />
                        </li>
                      )}
                    </For>
                  </ul>
                </Disclosure>
              </Show>
            </Show>
          </Show>
        </div>
      </Show>

      <Show when={!showArchived() && jumpable()}>
        <MenuPanel
          anchor={jumpAnchor()}
          open={jumpOpen()}
          sheet={groupNarrow()}
          label={groupReading() ? t("group.reading.jump") : t("boards.lanes.jump")}
          onClose={() => setJumpOpen(false)}
          align="start"
          minWidth={200}
          maxWidth={280}
          class="board-lanes__jump-menu"
          panelRef={(element) => {
            jumpMenu = element;
          }}
        >
          <For each={readingGroups()}>
            {(lane) => (
              <MenuItem
                icon={
                  lane === "direct"
                    ? undefined
                    : ((groupReading() ? GROUP_LANE_ICONS : LANE_ICONS)[lane as BoardTaskLane] ??
                      undefined)
                }
                start={
                  lane === "direct" ? (
                    <span
                      class="board-lanes__dot board-lanes__dot--waiting"
                      data-reading-dot="direct"
                      aria-hidden="true"
                    />
                  ) : undefined
                }
                label={
                  lane === "direct"
                    ? t("group.directory.waiting")
                    : t(LANE_LABELS[lane as BoardTaskLane])
                }
                count={count(lane)}
                ariaCurrent={stacked() && currentLane() === lane ? "page" : undefined}
                iconEnd={stacked() && currentLane() === lane ? "check" : undefined}
                data-lane-jump={lane}
                onSelect={() => jumpTo(lane)}
              />
            )}
          </For>
          <Show when={groupReading() && props.onLoadArchived}>
            <MenuSeparator />
            <MenuItem
              icon="inbox"
              label={t("boards.lane.viewArchived")}
              onSelect={() => openArchived(jumpAnchor(), "jump")}
            />
          </Show>
        </MenuPanel>
      </Show>
      <Show when={menuTask()}>
        {(task) => (
          <TaskCardMenu
            open={menuOpen()}
            anchor={menuTarget()?.anchor}
            point={menuTarget()?.point ?? null}
            menuId={cardMenuId}
            task={task()}
            title={titleOf(task())}
            permissions={permissionsFor(task())}
            commands={menuTarget()!.commands}
            source={sourceMenuFor(task())}
            onCopyLink={(copied) => {
              copyLinkFeedback.copy(
                buildThreadLink(copied.group, copied.thread, spaceExternalOrigin()),
              );
            }}
            onClose={closeCardMenu}
            onOpen={props.onOpen}
            onEdit={props.onEdit}
            onSetReady={props.onSetReady}
            onChanged={(changed) => {
              setActionError(null);
              props.onTaskChanged?.(changed);
            }}
            onError={(message) => setActionError(message)}
          />
        )}
      </Show>
      <Show when={confirmArchiveCompleted()}>
        <ConfirmDialog
          title={t("boards.lane.archiveAllConfirmTitle")}
          message={t("boards.lane.archiveAllConfirmHint", { count: completedActive().length })}
          confirmLabel={t("boards.lane.archiveAll")}
          cancelLabel={t("common.cancel")}
          busy={archiveBusy()}
          error={confirmError() ?? undefined}
          onCancel={() => {
            if (archiveBusy()) return;
            setConfirmArchiveCompleted(false);
            setConfirmError(null);
          }}
          onConfirm={() => void runArchiveCompleted()}
        />
      </Show>
    </section>
  );
}
