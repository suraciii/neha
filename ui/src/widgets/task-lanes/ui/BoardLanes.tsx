import { createEffect, createMemo, createSignal, For, onCleanup, onSettled, Show } from "solid-js";
import { BotAvatar } from "@/entities/bot";
import type { Account, Bot, BotPicture, Commands, TaskView } from "@/shared/api";
import { type MessageKey, t } from "@/shared/i18n";
import { botDisplayName } from "@/shared/lib/computers";
import {
  BOARD_TASK_LANES,
  type BoardTaskLane,
  boardTaskLane,
  openNeeds,
  sortBoardTasks,
  type TaskFilter,
  type TaskPermissions,
  type TaskRequestItem,
  taskDisplayTitle,
  taskExecutor,
  taskFilterActive,
  taskFilterAssignees,
  taskFilterTags,
  taskMatchesFilter,
  tasksById,
  unknownNeeds,
} from "@/shared/lib/domain";
import {
  createNarrowViewport,
  isContextMenuKey,
  shouldYieldToNativeContextMenu,
  useReducedMotion,
} from "@/shared/lib/interaction";
import Badge from "@/shared/ui/Badge";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import Disclosure from "@/shared/ui/Disclosure";
import EmptyState from "@/shared/ui/EmptyState";
import { Select } from "@/shared/ui/Field";
import FilterChip from "@/shared/ui/FilterChip";
import Icon, { type IconName } from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import { MenuItem, MenuPanel } from "@/shared/ui/Menu";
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
  // Every Task the Board can read. Dependency names resolve from this list
  // before the filter hides a lane, so one card never changes another's reason.
  tasks: TaskView[];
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
  const filtered = () => taskFilterActive(props.filter);
  const tags = createMemo(() => taskFilterTags(props.tasks));
  const assignees = createMemo(() => taskFilterAssignees(props.tasks));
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
    const chosen = props.filter.assignee;
    if (chosen !== null) {
      parts.push(chosen === "" ? t("task.unassigned") : botOption(chosen));
    }
    parts.push(...props.filter.tags);
    return parts;
  };
  const summary = () => activeParts().join(" · ");
  const visibleCount = () =>
    props.tasks.filter((task) => taskMatchesFilter(task, props.filter)).length;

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
    props.onFilterChange({ tags: [], assignee: null });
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
  lane: BoardTaskLane;
  top: number;
  bottom: number;
}

// A Board's own Task rows, grouped into four reading lanes. A Task has one
// entry, one assignee, and at most one dependency sentence; the lane count and
// the cards always describe the same visible set.
export default function BoardTaskLanes(props: BoardTaskLanesProps) {
  const [canceledOpen, setCanceledOpen] = createSignal(false);
  const [width, setWidth] = createSignal(0);
  const [current, setCurrent] = createSignal<BoardTaskLane | null>(null);
  const [jumpOpen, setJumpOpen] = createSignal(false);
  const [jumpAnchor, setJumpAnchor] = createSignal<HTMLButtonElement>();
  const [menuTarget, setMenuTarget] = createSignal<{
    taskId: string;
    anchor: HTMLElement;
    point: { x: number; y: number } | null;
    commands: Commands;
  } | null>(null);
  const [menuOpen, setMenuOpen] = createSignal(false);
  const [actionError, setActionError] = createSignal<string | null>(null);
  const narrowViewport = createNarrowViewport();
  const reducedMotion = useReducedMotion();
  let root: HTMLDivElement | undefined;
  let scrollHost: HTMLElement | Window = window;
  let frame = 0;
  let stopListening: (() => void) | undefined;
  let lastRestored: string | null = null;
  let pendingFocus: string | null = null;
  let jumpMenu: HTMLDivElement | undefined;
  let focusInLanes = false;
  const laneElements = new Map<BoardTaskLane, HTMLElement>();

  onCleanup(() => {
    stopListening?.();
    if (frame !== 0) cancelFrame(frame);
    frame = 0;
    jumpMenu = undefined;
  });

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

  const byTask = createMemo(() => tasksById(props.tasks));
  const visible = createMemo(() =>
    props.tasks.filter((task) => taskMatchesFilter(task, props.filter)),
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
    for (const task of ordered()) groups.get(effectiveLane(task))?.push(task);
    return groups;
  });
  const lanes = createMemo<BoardTaskLane[]>(() => {
    if (!stacked()) return [...BOARD_TASK_LANES];
    return STACKED_ORDER.filter((lane) => (laneTasks().get(lane)?.length ?? 0) > 0);
  });
  const canceled = createMemo(() => laneTasks().get("canceled") ?? []);
  const onlyCanceled = () =>
    visible().length > 0 && visible().every((task) => effectiveLane(task) === "canceled");
  const filtered = () => taskFilterActive(props.filter);

  // Open Canceled work is a reading group too. A closed fold has no geometry
  // and no jump row; only-canceled lists keep their summary as the sole title.
  const readingGroups = createMemo<BoardTaskLane[]>(() => [
    ...lanes(),
    ...(canceledOpen() && canceled().length > 0 ? (["canceled"] as const) : []),
  ]);
  const currentBarVisible = () => stacked() && visible().length > 0 && !onlyCanceled();
  const currentLane = () => {
    if (!currentBarVisible()) return null;
    const list = readingGroups();
    const active = current();
    return active !== null && list.includes(active) ? active : (list[0] ?? null);
  };
  const jumpable = () => currentBarVisible() && readingGroups().length > 1;

  function groupElement(lane: BoardTaskLane): HTMLElement | undefined {
    return lane === "canceled"
      ? (root?.querySelector<HTMLElement>(".board-lanes__canceled") ?? undefined)
      : laneElements.get(lane);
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
        if (!root?.isConnected || !focusInLanes) return;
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

  function titleOf(task: TaskView): string {
    // An explicit Task title wins, then its Thread preview; the internal Task
    // ID is never shown.
    return taskDisplayTitle(task, props.titles, t("boards.task.untitled"));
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
          text: count > 1 ? t("boards.task.waitingMany", { count }) : t("boards.task.waiting"),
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
      case "failed":
        return {
          text: task.state_reason?.trim() || t("boards.task.failed"),
          tone: "failed",
          icon: "alert",
        };
      case "in_progress":
        return task.active_run === null
          ? { text: t("boards.task.replied"), tone: "in_progress", icon: null }
          : null;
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
      canOpen: true,
      canEdit: props.onEdit !== undefined,
      hasSource: sourceMenuFor(task) !== null,
    });
  }

  // A menu with fewer than two actions never replaces the card's own click or
  // the browser's native menu.
  const menuAvailable = (task: TaskView) => menuReady() && menuActionCount(task) >= 2;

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
    props.onFilterChange({ tags: [], assignee: null });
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
        const cards = [...root.querySelectorAll<HTMLButtonElement>("[data-task]")];
        const card = cards.find((known) => known.dataset.task === wanted);
        // A Task that left the lanes, or moved into the folded Canceled
        // section, cannot take focus back: the list itself is the available
        // entry then, not an unrelated neighbour.
        const collapsed = card?.closest("details")?.open === false;
        const target = card !== undefined && !collapsed ? card : root;
        target.focus();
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
        const card = cards.find((known) => known.dataset.task === wanted);
        const collapsed = card?.closest("details")?.open === false;
        if (card !== undefined && !collapsed) card.focus();
        else root.focus();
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

  function count(lane: BoardTaskLane): number {
    return laneTasks().get(lane)?.length ?? 0;
  }

  const sparse = () =>
    props.tasks.length > 0 &&
    props.tasks.every((task) => effectiveLane(task) === "todo") &&
    !stacked();

  // Native scrolling owns the motion and any reader interruption. MenuPanel
  // has already returned focus to the one persistent trigger before this runs.
  function jumpTo(lane: BoardTaskLane): void {
    if (!jumpable() || !readingGroups().includes(lane)) return;
    const element = groupElement(lane);
    if (!element?.isConnected || count(lane) === 0) return;
    setJumpOpen(false);
    element.scrollIntoView?.({
      block: "start",
      behavior: reducedMotion() ? "auto" : "smooth",
    });
  }

  // One Task's Bot: the one working it, then the assignment; an ID this page
  // cannot resolve says so instead of showing the internal ID.
  function TaskPerson(props: { task: TaskView }) {
    return (
      <span class="board-lanes__person">
        <Show when={taskExecutor(props.task)} fallback={<span>{t("task.unassigned")}</span>}>
          {(id) => (
            <Show when={botOf(id())} fallback={<span>{t("boards.task.botUnavailable")}</span>}>
              {(bot) => (
                <>
                  <BotAvatar name={bot().name} picture={bot().picture} size="sm" />
                  <span>{bot().name}</span>
                </>
              )}
            </Show>
          )}
        </Show>
      </span>
    );
  }

  function LaneHeading(props: { lane: BoardTaskLane }) {
    return (
      <>
        <Show when={LANE_ICONS[props.lane]}>{(icon) => <Icon name={icon()} size="sm" />}</Show>
        <span>{t(LANE_LABELS[props.lane])}</span>
        <span class="board-lanes__count">{count(props.lane)}</span>
      </>
    );
  }

  function Card(card: { task: TaskView }) {
    const dependents = () => props.dependentsByTask?.[card.task.task] ?? 0;
    const requests = () => itemsFor(card.task);
    const singleQuestion = () =>
      requests().length === 1 &&
      requests()[0]?.kind === "question" &&
      requestSummary(card.task) !== null;
    return (
      <div class="board-lanes__card-row">
        <button
          class="board-lanes__card"
          type="button"
          data-task={card.task.task}
          aria-keyshortcuts={menuAvailable(card.task) ? "ContextMenu Shift+F10" : undefined}
          onClick={() => {
            if (menuOpen()) setMenuOpen(false);
            props.onOpen(card.task);
          }}
          onContextMenu={(event) => {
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
            if (!isContextMenuKey(event)) return;
            if (!openCardMenu(card.task, event.currentTarget, null)) return;
            event.preventDefault();
          }}
        >
          <span class="board-lanes__card-copy">
            <span class="board-lanes__card-head">
              <span class="board-lanes__card-name">
                <Show when={requests().length === 0 && props.threadUnreadOf?.(card.task) === true}>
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
            <Show when={reasonFor(card.task) !== null || dependents() > 0}>
              <span class="board-lanes__reasons">
                <Show when={reasonFor(card.task)}>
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
          </span>
          <span class="board-lanes__card-meta">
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
        </button>
        <Show when={menuAvailable(card.task)}>
          <IconButton
            icon="more"
            size="sm"
            class="board-lanes__card-more"
            label={t("task.menu.label", { name: titleOf(card.task) })}
            data-task-menu={card.task.task}
            ariaHasPopup="menu"
            ariaExpanded={menuOpen() && menuTarget()?.taskId === card.task.task}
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

  return (
    <section
      class={`board-lanes${sparse() ? " board-lanes--sparse" : ""}`}
      ref={root}
      tabindex="-1"
      aria-label={t("boards.tab.tasks")}
    >
      <Show when={actionError()}>
        {(said) => (
          <Banner tone="error" class="board-lanes__banner" onDismiss={() => setActionError(null)}>
            {said()}
          </Banner>
        )}
      </Show>
      <Show
        when={visible().length > 0}
        fallback={
          <EmptyState
            class="board-lanes__empty"
            live
            title={filtered() ? t("task.filter.empty") : (props.emptyTitle ?? t("task.list.empty"))}
            description={filtered() ? undefined : props.emptyDescription}
            action={
              <Show when={filtered()}>
                <Button variant="quiet" onClick={clearFilters}>
                  {t("task.filter.clear")}
                </Button>
              </Show>
            }
          />
        }
      >
        <div class="board-lanes__reading">
          <Show when={currentBarVisible()}>
            <div class="board-lanes__current" data-current={currentLane() ?? undefined}>
              <Show
                when={jumpable()}
                fallback={
                  <span class="board-lanes__lane-heading board-lanes__current-label">
                    <LaneHeading lane={currentLane() ?? "todo"} />
                  </span>
                }
              >
                <button
                  type="button"
                  class="board-lanes__jump-control"
                  aria-haspopup="menu"
                  aria-expanded={jumpOpen() ? "true" : "false"}
                  aria-label={t("boards.lanes.jumpTo", {
                    lane: t(LANE_LABELS[currentLane() ?? "todo"]),
                    count: count(currentLane() ?? "todo"),
                  })}
                  onClick={(event) => {
                    setJumpAnchor(event.currentTarget);
                    setJumpOpen((open) => !open);
                  }}
                >
                  <LaneHeading lane={currentLane() ?? "todo"} />
                  <Icon name="chevron-down" size="sm" />
                </button>
              </Show>
            </div>
          </Show>
          <Show when={!onlyCanceled()}>
            <div class="board-lanes__lanes">
              <For each={lanes()}>
                {(lane, index) => {
                  onCleanup(() => laneElements.delete(lane));
                  return (
                    <section
                      class="board-lanes__lane"
                      aria-labelledby={`board-lane-${lane}`}
                      data-lane={lane}
                      ref={(element) => {
                        laneElements.set(lane, element);
                      }}
                    >
                      <h2
                        class={`board-lanes__lane-title${currentBarVisible() && index() === 0 ? " sr-only" : ""}`}
                        id={`board-lane-${lane}`}
                      >
                        <span class="board-lanes__lane-heading">
                          <LaneHeading lane={lane} />
                        </span>
                      </h2>
                      <ul class="board-lanes__stack">
                        <For each={laneTasks().get(lane) ?? []}>
                          {(task) => (
                            <li>
                              <Card task={task} />
                            </li>
                          )}
                        </For>
                      </ul>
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
                  <span class="board-lanes__count">{canceled().length}</span>
                </>
              }
            >
              <ul class="board-lanes__stack">
                <For each={canceled()}>
                  {(task) => (
                    <li>
                      <Card task={task} />
                    </li>
                  )}
                </For>
              </ul>
            </Disclosure>
          </Show>
        </div>
      </Show>

      <Show when={currentBarVisible() && jumpable()}>
        <MenuPanel
          anchor={jumpAnchor()}
          open={jumpOpen()}
          label={t("boards.lanes.jump")}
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
                icon={LANE_ICONS[lane] ?? undefined}
                label={t(LANE_LABELS[lane])}
                count={count(lane)}
                ariaCurrent={currentLane() === lane ? "page" : undefined}
                iconEnd={currentLane() === lane ? "check" : undefined}
                data-lane-jump={lane}
                onSelect={() => jumpTo(lane)}
              />
            )}
          </For>
        </MenuPanel>
      </Show>
      <Show when={menuTask()}>
        {(task) => (
          <TaskCardMenu
            open={menuOpen()}
            anchor={menuTarget()?.anchor}
            point={menuTarget()?.point ?? null}
            task={task()}
            title={titleOf(task())}
            permissions={permissionsFor(task())}
            commands={menuTarget()!.commands}
            source={sourceMenuFor(task())}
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
    </section>
  );
}
