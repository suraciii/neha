import { createEffect, createMemo, createSignal, For, onCleanup, onSettled, Show } from "solid-js";
import type { Bot, BotPicture, TaskView } from "@/shared/api";
import { type MessageKey, t } from "@/shared/i18n";
import { botDisplayName } from "@/shared/lib/computers";
import {
  BOARD_TASK_LANES,
  type BoardTaskLane,
  boardTaskLane,
  openNeeds,
  sortBoardTasks,
  type TaskFilter,
  type TaskRequestItem,
  taskExecutor,
  taskFilterActive,
  taskFilterAssignees,
  taskFilterTags,
  taskMatchesFilter,
  tasksById,
  unknownNeeds,
} from "@/shared/lib/domain";
import { createNarrowViewport, useReducedMotion } from "@/shared/lib/interaction";
import Badge from "@/shared/ui/Badge";
import BotAvatar from "@/shared/ui/BotAvatar";
import Button from "@/shared/ui/Button";
import Disclosure from "@/shared/ui/Disclosure";
import EmptyState from "@/shared/ui/EmptyState";
import { Select } from "@/shared/ui/Field";
import FilterChip from "@/shared/ui/FilterChip";
import Icon, { type IconName } from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import { MenuItem, MenuPanel } from "@/shared/ui/Menu";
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
  tone: "waiting" | "ready" | "blocked" | "failed";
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

function canScroll(host: HTMLElement | Window): boolean {
  if (host instanceof HTMLElement) return host.scrollHeight > host.clientHeight + 1;
  const doc = document.documentElement;
  const height = window.innerHeight || doc.clientHeight;
  const scrollHeight = Math.max(doc.scrollHeight, document.body?.scrollHeight ?? 0);
  return scrollHeight > height + 1;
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
  height: number;
  heading: HTMLElement;
}

interface PendingJump {
  lane: BoardTaskLane;
  token: number;
  element: HTMLElement;
  lastTop: number | null;
  lastBottom: number | null;
  stableFrames: number;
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
  const narrowViewport = createNarrowViewport();
  const reducedMotion = useReducedMotion();
  let root: HTMLDivElement | undefined;
  let scrollHost: HTMLElement | Window = window;
  let frame = 0;
  let stopListening: (() => void) | undefined;
  let lastRestored: string | null = null;
  let pendingFocus: string | null = null;
  let pendingJump: PendingJump | null = null;
  let jumpToken = 0;
  let focusInLanes = false;
  const laneElements = new Map<BoardTaskLane, HTMLElement>();

  onCleanup(() => {
    stopListening?.();
    if (frame !== 0) cancelFrame(frame);
    frame = 0;
    pendingJump = null;
    jumpToken += 1;
  });

  onSettled(() => {
    if (!root) return;
    scrollHost = scrollHostOf(root);
    const doc = root.ownerDocument;
    const onScroll = () => scheduleMeasure();
    const onResize = () => scheduleMeasure();
    const onFonts = () => scheduleMeasure();
    const onLaneFocusIn = () => {
      focusInLanes = true;
    };
    const onLaneFocusOut = (event: FocusEvent) => {
      const next = event.relatedTarget;
      // A null related target is how jsdom and browsers report the focused
      // node itself being removed. Preserve the fact that focus belonged to
      // the lanes so the layout change can move it to the list fallback.
      if (next instanceof Node && next !== root?.ownerDocument.body) {
        focusInLanes = root?.contains(next) === true;
      }
    };
    const onDocumentFocusIn = (event: FocusEvent) => {
      if (event.target instanceof Node && !root?.contains(event.target)) focusInLanes = false;
    };
    const cancelForUserScroll = () => {
      if (pendingJump === null) return;
      const restoreFocus = root?.contains(document.activeElement) === true;
      cancelPendingJump();
      measure();
      if (restoreFocus) restoreCurrentLaneFocus();
    };
    const onScrollKeyDown = (event: KeyboardEvent) => {
      if (!["ArrowUp", "ArrowDown", "PageUp", "PageDown", "Home", "End", " "].includes(event.key)) {
        return;
      }
      const target = event.target;
      if (target instanceof HTMLElement) {
        // Space activates a focused button; arrows change a native select.
        // Neither is the reader scrolling the lane list.
        if (event.key === " " && target.closest("button, a, [role='menuitem']")) return;
        if (
          event.key !== " " &&
          target.closest("input, select, textarea, [contenteditable='true']")
        ) {
          return;
        }
      }
      cancelForUserScroll();
    };
    const onPointerDown = (event: PointerEvent) => {
      if (pendingJump === null) return;
      if (event.target instanceof Node && !root?.contains(event.target)) focusInLanes = false;
      // A pointer press is also a reader's request to stop the animation. A
      // same-position instant scroll cancels the browser's smooth scroll too.
      if (scrollHost instanceof HTMLElement) {
        scrollHost.scrollTo?.({
          top: scrollHost.scrollTop,
          left: scrollHost.scrollLeft,
          behavior: "auto",
        });
      } else {
        window.scrollTo?.({ top: window.scrollY, left: window.scrollX, behavior: "auto" });
      }
      cancelForUserScroll();
    };
    scrollHost.addEventListener("scroll", onScroll, { passive: true });
    // A scroll event does not bubble, so a capture listener on the document
    // hears every ancestor that scrolls, even one whose overflow style is not
    // observable from here.
    doc.addEventListener("scroll", onScroll, { capture: true, passive: true });
    doc.addEventListener("wheel", cancelForUserScroll, { capture: true, passive: true });
    doc.addEventListener("touchmove", cancelForUserScroll, { capture: true, passive: true });
    doc.addEventListener("keydown", onScrollKeyDown, { capture: true });
    doc.addEventListener("pointerdown", onPointerDown, { capture: true });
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
      doc.removeEventListener("wheel", cancelForUserScroll, { capture: true });
      doc.removeEventListener("touchmove", cancelForUserScroll, { capture: true });
      doc.removeEventListener("keydown", onScrollKeyDown, { capture: true });
      doc.removeEventListener("pointerdown", onPointerDown, { capture: true });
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

  const ordered = createMemo(() => sortBoardTasks(visible(), requestCount));
  const laneTasks = createMemo(() => {
    const groups = new Map<BoardTaskLane, TaskView[]>();
    for (const lane of [...BOARD_TASK_LANES, "canceled" as const]) groups.set(lane, []);
    for (const task of ordered()) groups.get(boardTaskLane(task.state))?.push(task);
    return groups;
  });
  const lanes = createMemo<BoardTaskLane[]>(() => {
    if (!stacked()) return [...BOARD_TASK_LANES];
    return STACKED_ORDER.filter((lane) => (laneTasks().get(lane)?.length ?? 0) > 0);
  });
  const canceled = createMemo(() => laneTasks().get("canceled") ?? []);
  const filtered = () => taskFilterActive(props.filter);

  // The group the jump control lives on is recomputed from the measured lane
  // positions, so no earlier selection stays lit after a scroll or refresh.
  // The four wide columns are read together and carry no current group; only
  // the stacked list marks one.
  const currentLane = () => {
    if (!stacked()) return null;
    const list = lanes();
    const active = current();
    return active !== null && list.includes(active) ? active : (list[0] ?? null);
  };
  const jumpable = () => stacked() && lanes().length > 1;

  function currentShifts(entries: LaneGeometry[]): void {
    for (const entry of entries) entry.heading.style.removeProperty("--board-lane-shift");
    if (!stacked()) return;
    // The pinned header is the last lane whose top has reached its own header's
    // height. Pulling an incoming header up by its measured distance keeps the
    // top edge opaque with one complete current title; holding the pinned
    // header down by its own lane's remaining height keeps it complete while
    // the next lane approaches from below.
    let pinnedIndex = -1;
    for (let index = 0; index < entries.length; index += 1) {
      const entry = entries[index];
      if (entry !== undefined && entry.top <= entry.height) pinnedIndex = index;
    }
    if (pinnedIndex < 0) return;
    const pinned = entries[pinnedIndex];
    if (pinned === undefined) return;
    let shift = 0;
    if (pinned.top > 0) {
      // A lane that approaches from below is pulled flush to the scroll port.
      // The first lane never jumps over content above it (a banner, for
      // example); its own sticky position handles reaching the top.
      if (pinnedIndex > 0) shift = -pinned.top;
    } else if (pinnedIndex < entries.length - 1 && pinned.bottom < pinned.height) {
      // Hold the title down while the next group approaches from below; the
      // last group has nothing to hand off to, so its title leaves with its
      // own rows and never covers the folded section beneath the lanes.
      shift = pinned.height - pinned.bottom;
    }
    if (shift !== 0) {
      entryShift(pinned, shift);
    }
  }

  function entryShift(entry: LaneGeometry, shift: number): void {
    const rounded = Math.round(shift * 100) / 100;
    entry.heading.style.setProperty("--board-lane-shift", `${rounded}px`);
  }

  function cancelPendingJump(): boolean {
    if (pendingJump === null) return false;
    pendingJump = null;
    jumpToken += 1;
    return root?.isConnected === true && (focusInLanes || root.contains(document.activeElement));
  }

  function focusCurrentLane(): void {
    if (!root?.isConnected) return;
    const lane = currentLane();
    const control =
      lane === null
        ? undefined
        : laneElements.get(lane)?.querySelector<HTMLButtonElement>(".board-lanes__jump-control");
    if (control?.isConnected) control.focus({ preventScroll: true });
    else root.focus({ preventScroll: true });
  }

  function restoreCurrentLaneFocus(): void {
    queueMicrotask(() => {
      if (!root?.isConnected) return;
      const doc = root.ownerDocument;
      const active = doc.activeElement;
      if (active !== null && active !== doc.body && !root.contains(active)) return;
      focusCurrentLane();
    });
  }

  function completePendingJump(jump: PendingJump): void {
    if (pendingJump !== jump) return;
    pendingJump = null;
    setCurrent(jump.lane);
    setJumpOpen(false);
    queueMicrotask(() => {
      if (jumpToken !== jump.token || !root?.isConnected) return;
      const doc = root.ownerDocument;
      const active = doc.activeElement;
      // A reader who moved the keyboard elsewhere while the list was scrolling
      // keeps it there; only a trigger still inside the lanes hands focus over.
      if (active !== null && active !== doc.body && active !== root && !root.contains(active)) {
        return;
      }
      const control = jump.element.querySelector<HTMLButtonElement>(".board-lanes__jump-control");
      if (control?.isConnected) control.focus({ preventScroll: true });
      else root.focus({ preventScroll: true });
    });
  }

  function stableJumpFrames(jump: PendingJump, target: LaneGeometry): number {
    const stable =
      jump.lastTop !== null &&
      jump.lastBottom !== null &&
      Math.abs(target.top - jump.lastTop) <= 1 &&
      Math.abs(target.bottom - jump.lastBottom) <= 1;
    jump.stableFrames = stable ? jump.stableFrames + 1 : 1;
    jump.lastTop = target.top;
    jump.lastBottom = target.bottom;
    return jump.stableFrames;
  }

  function computeLanes(): void {
    if (!root?.isConnected) return;
    const list = lanes();
    if (!stacked() || list.length === 0) {
      for (const heading of root.querySelectorAll<HTMLElement>(".board-lanes__lane-title")) {
        heading.style.removeProperty("--board-lane-shift");
      }
      const restoreFocus = cancelPendingJump();
      setCurrent(null);
      if (restoreFocus) restoreCurrentLaneFocus();
      return;
    }
    const hostRect = scrollHost instanceof HTMLElement ? scrollHost.getBoundingClientRect() : null;
    const hostTop = hostRect?.top ?? 0;
    const entries: LaneGeometry[] = [];
    for (const lane of list) {
      const element = laneElements.get(lane);
      const heading = element?.querySelector<HTMLElement>(".board-lanes__lane-title");
      if (!element || !heading) continue;
      const laneRect = element.getBoundingClientRect();
      const headingRect = heading.getBoundingClientRect();
      entries.push({
        lane,
        top: laneRect.top - hostTop,
        bottom: laneRect.bottom - hostTop,
        height: headingRect.height,
        heading,
      });
    }
    if (entries.length === 0) {
      const restoreFocus = cancelPendingJump();
      setCurrent(list[0] ?? null);
      if (restoreFocus) restoreCurrentLaneFocus();
      return;
    }
    // A test DOM without layout reports every rect as zero; the first lane is
    // then the honest current group until a real scroll reports positions.
    const laidOut =
      entries.some((entry) => entry.top !== 0 || entry.bottom !== 0 || entry.height !== 0) ||
      (hostRect !== null && hostRect.height > 0);
    if (!laidOut) {
      for (const entry of entries) entry.heading.style.removeProperty("--board-lane-shift");
      const jump = pendingJump;
      if (jump !== null) completePendingJump(jump);
      else setCurrent(list[0] ?? null);
      return;
    }
    let pinned: BoardTaskLane | null = null;
    for (const entry of entries) {
      if (entry.top <= entry.height) pinned = entry.lane;
    }
    currentShifts(entries);
    const atEnd = atScrollEnd(scrollHost);
    const nextCurrent = atEnd
      ? (list[list.length - 1] ?? list[0] ?? null)
      : (pinned ?? list[0] ?? null);
    let restoreFocus = false;
    const jump = pendingJump;
    if (jump !== null) {
      const target = entries.find((entry) => entry.lane === jump.lane);
      const active = current();
      if (
        !jump.element.isConnected ||
        !jumpable() ||
        !list.includes(jump.lane) ||
        (active !== null && !list.includes(active)) ||
        count(jump.lane) === 0 ||
        target === undefined
      ) {
        restoreFocus = cancelPendingJump();
      } else if (atEnd && jump.lane !== list[list.length - 1]) {
        // The target can no longer become the last group at this scroll end.
        restoreFocus = cancelPendingJump();
      } else if (
        (atEnd && jump.lane === list[list.length - 1]) ||
        (pinned === jump.lane && stableJumpFrames(jump, target) >= 2) ||
        !canScroll(scrollHost)
      ) {
        completePendingJump(jump);
        return;
      } else {
        if (pinned !== jump.lane) jump.stableFrames = 0;
        // Smooth scrolling emits a final scroll event before its last frame.
        // Keep measuring until the target is stable instead of waiting for an
        // event that may never follow.
        scheduleMeasure();
        return;
      }
    }
    if (nextCurrent !== current()) {
      setCurrent(nextCurrent);
      if (jumpOpen()) setJumpOpen(false);
    }
    if (restoreFocus) restoreCurrentLaneFocus();
  }

  function measure(): void {
    if (!root?.isConnected) return;
    const nextWidth = root.getBoundingClientRect().width ?? 0;
    setWidth(nextWidth);
    computeLanes();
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
      lanes: lanes(),
      stacked: stacked(),
      visible: visible().length,
      canceled: canceled().length,
    }),
    () => scheduleMeasure(),
  );

  // A wide layout has no jump control, so an open menu cannot stay anchored
  // to a control that no longer exists.
  createEffect(
    () => jumpable(),
    (available) => {
      if (!available) setJumpOpen(false);
    },
  );

  function titleOf(task: TaskView): string {
    const preview = props.titles[task.root_message] ?? props.titles[task.thread];
    // A Thread preview is the Task's readable name. While it is missing, a
    // neutral label is honest; the internal Task ID is never shown.
    return preview !== undefined && preview.trim() !== "" ? preview : t("boards.task.untitled");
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
        return { text: t("boards.task.blocked"), tone: "blocked", icon: "message" };
      case "failed":
        return { text: t("boards.task.failed"), tone: "failed", icon: "alert" };
      default:
        return null;
    }
  }

  // The chip an answerable request shows: a Question, Credential, or takeover
  // waits for a reply; an Approval waits for approval. Several requests on one
  // Task keep the first request's kind and count every item.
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
  const onlyCanceled = () =>
    visible().length > 0 && visible().every((task) => boardTaskLane(task.state) === "canceled");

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
    props.tasks.every((task) => boardTaskLane(task.state) === "todo") &&
    !stacked();

  // A smooth jump keeps the trigger that opened it mounted and focused while
  // the browser scrolls. The measured target, not the menu choice, commits the
  // new current group; a newer jump invalidates this one's token.
  function jumpTo(lane: BoardTaskLane): void {
    if (!jumpable() || !lanes().includes(lane)) return;
    const element = laneElements.get(lane);
    if (!element?.isConnected || count(lane) === 0) return;
    const jump: PendingJump = {
      lane,
      token: ++jumpToken,
      element,
      lastTop: null,
      lastBottom: null,
      stableFrames: 0,
    };
    pendingJump = jump;
    setJumpOpen(false);
    const behavior = reducedMotion() ? "auto" : "smooth";
    element.scrollIntoView?.({
      block: "start",
      behavior,
    });
    // Reduced motion (or a DOM without scrollIntoView) has no animation to
    // wait for, but still moves focus to the chosen group's control.
    if (behavior === "auto" || typeof element.scrollIntoView !== "function") {
      completePendingJump(jump);
    } else {
      scheduleMeasure();
    }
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
    return (
      <button
        class="board-lanes__card"
        type="button"
        data-task={card.task.task}
        onClick={() => props.onOpen(card.task)}
      >
        <span class="board-lanes__card-copy">
          <span class="board-lanes__card-head">
            <span class="board-lanes__card-name">{titleOf(card.task)}</span>
            <Show when={itemsFor(card.task).length > 0}>
              <Badge
                tone="accent"
                class="board-lanes__request"
                icon={itemsFor(card.task)[0]?.kind === "approval" ? "shield" : "message"}
              >
                {requestChipLabel(itemsFor(card.task))}
              </Badge>
            </Show>
          </span>
          <Show when={requestSummary(card.task)}>
            {(summary) => <span class="board-lanes__preview">{summary()}</span>}
          </Show>
          <Show when={reasonFor(card.task) !== null || dependents() > 0}>
            <span class="board-lanes__reasons">
              <Show when={reasonFor(card.task)}>
                {(reason) => (
                  <Show when={!(requestCount(card.task) > 0 && reason().tone === "blocked")}>
                    <span class={`board-lanes__why board-lanes__why--${reason().tone}`}>
                      <Show when={reason().icon}>{(icon) => <Icon name={icon()} size="sm" />}</Show>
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
    );
  }

  return (
    <section
      class={`board-lanes${sparse() ? " board-lanes--sparse" : ""}`}
      ref={root}
      tabindex="-1"
      aria-label={t("boards.tab.tasks")}
    >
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
        <Show when={!onlyCanceled()}>
          <div class="board-lanes__lanes">
            <For each={lanes()}>
              {(lane) => {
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
                      class={`board-lanes__lane-title${currentLane() === lane ? " is-current" : ""}`}
                      id={`board-lane-${lane}`}
                      data-current={currentLane() === lane ? "true" : undefined}
                    >
                      <Show
                        when={jumpable() && currentLane() === lane}
                        fallback={
                          <span class="board-lanes__lane-heading">
                            <LaneHeading lane={lane} />
                          </span>
                        }
                      >
                        <button
                          type="button"
                          class="board-lanes__jump-control"
                          aria-haspopup="menu"
                          aria-expanded={jumpOpen() ? "true" : "false"}
                          aria-label={t("boards.lanes.jumpTo", {
                            lane: t(LANE_LABELS[lane]),
                            count: count(lane),
                          })}
                          onClick={(event) => {
                            setJumpAnchor(event.currentTarget);
                            setJumpOpen((open) => !open);
                          }}
                        >
                          <LaneHeading lane={lane} />
                          <Icon name="chevron-down" size="sm" />
                        </button>
                      </Show>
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
      </Show>

      <Show when={jumpable()}>
        <MenuPanel
          anchor={jumpAnchor()}
          open={jumpOpen()}
          label={t("boards.lanes.jump")}
          onClose={() => setJumpOpen(false)}
          align="start"
          minWidth={200}
          maxWidth={280}
          class="board-lanes__jump-menu"
        >
          <For each={lanes()}>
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
    </section>
  );
}
