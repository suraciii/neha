import { createEffect, createMemo, createSignal, For, onSettled, Show } from "solid-js";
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
  // The Board toolbar owns the one Filter entry; the panel stays with the list.
  filtersOpen: boolean;
  onFiltersOpenChange: (open: boolean) => void;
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

interface TaskReason {
  text: string;
  tone: "waiting" | "ready" | "blocked" | "failed";
  icon: IconName | null;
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

// A Board's own Task rows, grouped into four reading lanes. A Task has one
// entry, one assignee, and at most one dependency sentence; the lane count and
// the cards always describe the same visible set.
export default function BoardTaskLanes(props: BoardTaskLanesProps) {
  const filtersOpen = () => props.filtersOpen;
  const [canceledOpen, setCanceledOpen] = createSignal(false);
  const [width, setWidth] = createSignal(0);
  const [topmost, setTopmost] = createSignal<BoardTaskLane | null>(null);
  const [jumpOpen, setJumpOpen] = createSignal(false);
  const [jumpAnchor, setJumpAnchor] = createSignal<HTMLButtonElement>();
  const narrowViewport = createNarrowViewport();
  const reducedMotion = useReducedMotion();
  let root: HTMLDivElement | undefined;
  let scrollHost: HTMLElement | Window = window;
  let lastRestored: string | null = null;
  let pendingFocus: string | null = null;
  const laneElements = new Map<BoardTaskLane, HTMLElement>();

  onSettled(() => {
    if (!root) return;
    scrollHost = scrollHostOf(root);
    const measure = () => {
      setWidth(root?.getBoundingClientRect().width ?? 0);
      markTopmost();
    };
    measure();
    const doc = root.ownerDocument;
    const onScroll = () => markTopmost();
    scrollHost.addEventListener("scroll", onScroll, { passive: true });
    // A scroll event does not bubble, so a capture listener on the document
    // hears every ancestor that scrolls, even one whose overflow style is not
    // observable from here.
    doc.addEventListener("scroll", onScroll, { capture: true, passive: true });
    window.addEventListener("resize", onScroll);
    let observer: ResizeObserver | undefined;
    if (typeof ResizeObserver !== "undefined") {
      observer = new ResizeObserver(measure);
      observer.observe(root);
    }
    return () => {
      observer?.disconnect();
      scrollHost.removeEventListener("scroll", onScroll);
      doc.removeEventListener("scroll", onScroll, { capture: true });
      window.removeEventListener("resize", onScroll);
    };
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
  const tags = createMemo(() => taskFilterTags(props.tasks));
  const assignees = createMemo(() => taskFilterAssignees(props.tasks));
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
  const retainedAssignee = () => {
    const chosen = props.filter.assignee;
    return chosen !== null && chosen !== "" && !assignees().includes(chosen) ? chosen : null;
  };
  const assigneeValue = () => {
    const chosen = props.filter.assignee;
    return chosen === null ? "any" : chosen === "" ? "none" : chosen;
  };

  // The group the jump control lives on is always the one at the top of the
  // viewport now; scrolling recomputes it, so no earlier selection stays lit.
  const currentLane = () => {
    const list = lanes();
    const current = topmost();
    return current !== null && list.includes(current) ? current : (list[0] ?? null);
  };
  const jumpable = () => stacked() && lanes().length > 1;

  function computeTopmost(list: BoardTaskLane[], isStacked: boolean): void {
    if (!root || !isStacked) {
      setTopmost(null);
      return;
    }
    const hostRect = scrollHost instanceof HTMLElement ? scrollHost.getBoundingClientRect() : null;
    const top = hostRect?.top ?? 0;
    const headings = list.flatMap((lane) => {
      const heading = laneElements
        .get(lane)
        ?.querySelector<HTMLElement>(".board-lanes__lane-title");
      if (!heading) return [];
      const rect = heading.getBoundingClientRect();
      return [{ lane, top: rect.top, height: rect.height }];
    });
    if (headings.length === 0) {
      setTopmost(null);
      return;
    }
    // A test DOM without layout reports every rect as zero; the first lane is
    // then the honest current group until a real scroll reports positions.
    const laidOut =
      (hostRect !== null && hostRect.height > 0) ||
      headings.some((heading) => heading.top !== 0 || heading.height !== 0);
    if (!laidOut) {
      setTopmost(headings[0]?.lane ?? null);
      return;
    }
    if (atScrollEnd(scrollHost)) {
      setTopmost(list.at(-1) ?? headings[0]?.lane ?? null);
      return;
    }
    const atTop = headings.filter((heading) => heading.top <= top + 2).at(-1);
    setTopmost(atTop?.lane ?? headings[0]?.lane ?? null);
  }

  function markTopmost(): void {
    computeTopmost(lanes(), stacked());
  }

  createEffect(
    () => ({ lanes: lanes(), stacked: stacked() }),
    ({ lanes: list, stacked: isStacked }) => computeTopmost(list, isStacked),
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

  // Filter options keep the same ID tail the rest of the client uses for
  // same-named Bots, so two Bots never collapse into one choice.
  function botOption(id: string): string {
    return botOf(id)?.name ?? t("boards.task.botUnavailable");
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

  // "Jump to group" only scrolls: the sticky current group is recomputed from
  // scroll position, so an earlier jump never stays highlighted.
  function jumpTo(lane: BoardTaskLane): void {
    if (!lanes().includes(lane)) return;
    setTopmost(lane);
    const element = laneElements.get(lane);
    element?.scrollIntoView?.({
      block: "start",
      behavior: reducedMotion() ? "auto" : "smooth",
    });
    queueMicrotask(() => {
      if (!root?.isConnected) return;
      const active = document.activeElement;
      if (active !== null && active !== document.body && !root.contains(active)) return;
      const button = element?.querySelector<HTMLButtonElement>(".board-lanes__jump-control");
      button?.focus({ preventScroll: true });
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

  return (
    <section
      class={`board-lanes${sparse() ? " board-lanes--sparse" : ""}`}
      ref={root}
      tabindex="-1"
      aria-label={t("boards.tab.tasks")}
    >
      <Show when={filtersOpen()}>
        <div class="board-lanes__filter-panel" id="board-task-filter-panel">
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
          <Show when={assignees().length > 0 || props.tasks.some((task) => task.assignee === null)}>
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
                <For each={assignees()}>{(id) => <option value={id}>{botOption(id)}</option>}</For>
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
              {(lane) => (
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
                    <Show when={LANE_ICONS[lane]}>
                      {(icon) => <Icon name={icon()} size="sm" />}
                    </Show>
                    <span>{t(LANE_LABELS[lane])}</span>
                    <span class="board-lanes__count">{count(lane)}</span>
                    <Show when={jumpable() && currentLane() === lane}>
                      <button
                        type="button"
                        class="board-lanes__jump-control"
                        aria-haspopup="menu"
                        aria-expanded={jumpOpen() ? "true" : "false"}
                        onClick={(event) => {
                          setJumpAnchor(event.currentTarget);
                          setJumpOpen(true);
                        }}
                      >
                        <span>{t("boards.lanes.jumpButton")}</span>
                        <Icon name="chevron-down" size="sm" />
                      </button>
                    </Show>
                  </h2>
                  <ul class="board-lanes__stack">
                    <For each={laneTasks().get(lane) ?? []}>
                      {(task) => (
                        <li>
                          <button
                            class="board-lanes__card"
                            type="button"
                            data-task={task.task}
                            onClick={() => props.onOpen(task)}
                          >
                            <span class="board-lanes__card-copy">
                              <span class="board-lanes__card-head">
                                <span class="board-lanes__card-name">{titleOf(task)}</span>
                                <Show when={itemsFor(task).length > 0}>
                                  <Badge
                                    tone="accent"
                                    class="board-lanes__request"
                                    icon={
                                      itemsFor(task)[0]?.kind === "approval" ? "shield" : "message"
                                    }
                                  >
                                    {requestChipLabel(itemsFor(task))}
                                  </Badge>
                                </Show>
                              </span>
                              <Show when={requestSummary(task)}>
                                {(summary) => <span class="board-lanes__preview">{summary()}</span>}
                              </Show>
                              <Show when={reasonFor(task)}>
                                {(reason) => (
                                  <Show
                                    when={!(requestCount(task) > 0 && reason().tone === "blocked")}
                                  >
                                    <span
                                      class={`board-lanes__why board-lanes__why--${reason().tone}`}
                                    >
                                      <Show when={reason().icon}>
                                        {(icon) => <Icon name={icon()} size="sm" />}
                                      </Show>
                                      <span>{reason().text}</span>
                                    </span>
                                  </Show>
                                )}
                              </Show>
                              <Show when={props.attachmentOf?.(task)}>
                                {(attachment) => (
                                  <span class="board-lanes__attachment">
                                    <Icon name={attachment().icon} size="sm" />
                                    <span>{attachment().label}</span>
                                  </span>
                                )}
                              </Show>
                            </span>
                            <span class="board-lanes__card-meta">
                              <TaskPerson task={task} />
                              <Show when={(props.dependentsByTask?.[task.task] ?? 0) > 0}>
                                <span class="board-lanes__ahead">
                                  <Icon name="branch" size="sm" />
                                  {t("boards.task.dependents", {
                                    count: props.dependentsByTask?.[task.task] ?? 0,
                                  })}
                                </span>
                              </Show>
                              <Show
                                when={props.sourceOf !== undefined}
                                fallback={
                                  <Show when={task.tags.length > 0}>
                                    <span class="board-lanes__labels">{task.tags.join(" · ")}</span>
                                  </Show>
                                }
                              >
                                <Show when={sourceFor(task)}>
                                  {(source) => (
                                    <span class="board-lanes__source">
                                      <Icon name={source().icon} size="sm" />
                                      <span class="board-lanes__source-name">{source().label}</span>
                                    </span>
                                  )}
                                </Show>
                              </Show>
                            </span>
                            <Icon name="chevron-right" size="sm" class="board-lanes__go" />
                          </button>
                        </li>
                      )}
                    </For>
                  </ul>
                </section>
              )}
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
                    <button
                      class="board-lanes__card"
                      type="button"
                      data-task={task.task}
                      onClick={() => props.onOpen(task)}
                    >
                      <span class="board-lanes__card-copy">
                        <span class="board-lanes__card-name">{titleOf(task)}</span>
                      </span>
                      <span class="board-lanes__card-meta">
                        <TaskPerson task={task} />
                        <Show
                          when={props.sourceOf !== undefined}
                          fallback={
                            <Show when={task.tags.length > 0}>
                              <span class="board-lanes__labels">{task.tags.join(" · ")}</span>
                            </Show>
                          }
                        >
                          <Show when={sourceFor(task)}>
                            {(source) => (
                              <span class="board-lanes__source">
                                <Icon name={source().icon} size="sm" />
                                <span class="board-lanes__source-name">{source().label}</span>
                              </span>
                            )}
                          </Show>
                        </Show>
                      </span>
                      <Icon name="chevron-right" size="sm" class="board-lanes__go" />
                    </button>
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
