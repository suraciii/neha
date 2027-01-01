import { Portal } from "@solidjs/web";
import { createEffect, createMemo, createSignal, For, Show } from "solid-js";
import { BotAvatar } from "@/entities/bot";
import type {
  Author,
  Bot,
  BotPicture,
  Group,
  TaskView,
  ThreadSummary,
  UnreadThreadSummary,
  User,
} from "@/shared/api";
import { locale, t } from "@/shared/i18n";
import {
  buildThreadLink,
  deriveTaskLiveActivity,
  groupThreadRunSignals,
  isActiveTaskState,
  isLiveInfoNotRunning,
  spaceExternalOrigin,
  type TaskLiveActivity,
  taskStalledAge,
  WAITING_KIND_KEYS,
} from "@/shared/lib/domain";
import { localizedFailureCopy } from "@/shared/lib/errors";
import { dateTimeLabel, dayLabel, isToday, plainPreview, timeOfDay } from "@/shared/lib/format";
import {
  createMediaQuery,
  createNowTicker,
  isContextMenuKey,
  shouldYieldToNativeContextMenu,
} from "@/shared/lib/interaction";
import Avatar from "@/shared/ui/Avatar";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import CopyLinkFeedback, { createCopyLinkFeedback } from "@/shared/ui/CopyLinkFeedback";
import DialogShell from "@/shared/ui/DialogShell";
import Icon from "@/shared/ui/Icon";
import { MenuItem, MenuPanel } from "@/shared/ui/Menu";
import Spinner from "@/shared/ui/Spinner";
import type { ThreadWaiting } from "../model/threadWaiting";
import {
  compareThreadsByLastMessage,
  threadBackgroundTone,
  threadHasLiveWork,
  threadLastMessage,
  threadTimeValue,
} from "../model/threadWork";
import { WAITING_ICONS } from "./chat/WaitJump";
import "./GroupThreads.css";

export type DirectoryFilter =
  "all" | "waiting" | "not_running" | "working" | "unread" | "mine" | "draft" | "archived";

const FILTERS: readonly DirectoryFilter[] = [
  "all",
  "waiting",
  "not_running",
  "working",
  "unread",
  "mine",
  "draft",
  "archived",
];

type RowAvatar =
  { kind: "bot"; name: string; picture?: BotPicture | null } | { kind: "user"; name: string };

function RowAvatarFace(props: { avatar: RowAvatar }) {
  return (
    <Show
      when={props.avatar.kind === "bot" ? props.avatar : null}
      fallback={<Avatar name={props.avatar.name} />}
    >
      {(bot) => <BotAvatar name={bot().name} picture={bot().picture} size="sm" />}
    </Show>
  );
}

interface GroupThreadsProps {
  group: Group;
  users: User[];
  bots: Bot[];
  threads: ThreadSummary[];
  tasks?: TaskView[];
  archivedThreads?: ThreadSummary[];
  archivedLoaded?: boolean;
  archivedLoading?: boolean;
  archivedError?: string | null;
  onLoadArchived?: (force?: boolean) => void | Promise<void>;
  // Whether these Threads came from a successful read. Only a read answer can
  // make an empty list mean "no Threads"; a failure keeps its own state.
  loaded: boolean;
  loading: boolean;
  error: string | null;
  onRetry: () => void;
  onOpen: (thread: string) => void;
  accountId?: string;
  // Draft text by Thread id, from the page's per-Thread composer drafts.
  drafts?: Record<string, string>;
  // Relevant unread Threads inside this Group, keyed by Thread root id.
  unreadThreads?: Record<string, UnreadThreadSummary>;
  // Marks every unread Thread in this Group read.
  onMarkAllRead?: () => void;
  // Waiting decisions keyed by Thread root, computed once by ChatView.
  waitingByThread?: ReadonlyMap<string, ThreadWaiting>;
  // Running coding work in one Group topic, with its Bot.
  codingThread?: (threadId: string) => { running: number; bot: string | null } | null;
  // Total running background processes per Thread (coding and non-coding).
  runningProcessesByThread?: ReadonlyMap<string, number>;
  // Whether `runningProcessesByThread` has settled for the current Group.
  // When false, active Tasks without a confirmed waiting/running signal stay
  // quiet instead of flashing "Not running".
  processesReady?: boolean;
  // Whether the Space connection is offline or confirmed reconnecting: stale
  // live activity indicators stay quiet without falsely showing "Not running".
  connectionUncertain?: boolean;
  // The Thread open beside this list on desktop, for the selected row.
  activeThreadId?: string | null;
  // The Thread the reader just returned from, so its row (or the nearest
  // visible neighbour after a filter change) gets the keyboard back without
  // moving the list's scroll position.
  restoreFocus?: string | null;
  onFocusRestored?: () => void;
  // Mobile Threads host the filter button in the view band beside the
  // segmented control. When the band is absent the directory keeps its own
  // entry so there is never a second filter button.
  filterMount?: HTMLElement;
}

// The Group's first-class Threads workbench: one list in last-Message time
// order, with filters applied as a subset of that order. Opening a Thread
// never reorders the list; only a new Message changes its time.
export default function GroupThreads(props: GroupThreadsProps) {
  const [filter, setFilter] = createSignal<DirectoryFilter>("all");
  const [filterOpen, setFilterOpen] = createSignal(false);
  const [rowMenu, setRowMenu] = createSignal<{
    threadId: string;
    anchor: HTMLElement;
    point: { x: number; y: number } | null;
  } | null>(null);
  const copyLinkFeedback = createCopyLinkFeedback();
  const groupPhone = createMediaQuery("(max-width: 900px)");
  const now = createNowTicker();
  let bodyEl: HTMLDivElement | undefined;
  let filterTrigger: HTMLButtonElement | undefined;
  let openOrder: string[] = [];
  let savedScrollTop = 0;
  let lastRestored: string | null = null;

  createEffect(
    () => props.group.id,
    (id, previous) => {
      if (previous === undefined || id === previous) return;
      setFilter("all");
      setFilterOpen(false);
      setRowMenu(null);
      copyLinkFeedback.clear();
      openOrder = [];
      savedScrollTop = 0;
      if (bodyEl) bodyEl.scrollTop = 0;
    },
  );

  function openRowMenu(
    threadId: string,
    anchor: HTMLElement,
    point: { x: number; y: number } | null,
  ): void {
    setRowMenu({ threadId, anchor, point });
  }

  function copyRowLink(threadId: string): void {
    copyLinkFeedback.copy(buildThreadLink(props.group.id, threadId, spaceExternalOrigin()));
  }

  createEffect(
    () => filter(),
    () => {
      if (bodyEl) bodyEl.scrollTop = 0;
    },
  );

  const boundTaskByThread = createMemo(() => {
    const map = new Map<string, TaskView>();
    for (const task of props.tasks ?? []) {
      if (task.state === "canceled") continue;
      map.set(task.thread, task);
      map.set(task.root_message, task);
    }
    return map;
  });
  const sinkTaskByThread = createMemo(() => {
    const map = new Map<string, TaskView>();
    for (const task of props.tasks ?? []) {
      map.set(task.thread, task);
      map.set(task.root_message, task);
    }
    return map;
  });
  const uncertain = () => props.connectionUncertain === true;
  const boundTask = (threadId: string) => boundTaskByThread().get(threadId) ?? null;
  const waitingEntry = (threadId: string) =>
    uncertain() ? undefined : props.waitingByThread?.get(threadId);
  const isUnread = (threadId: string) => Boolean(props.unreadThreads?.[threadId]);
  const runningCoding = (threadId: string) =>
    uncertain() ? 0 : (props.codingThread?.(threadId)?.running ?? 0);
  const runningProcesses = (threadId: string) =>
    uncertain()
      ? 0
      : Math.max(runningCoding(threadId), props.runningProcessesByThread?.get(threadId) ?? 0);
  const runSignalsFor = (threadId: string, task: TaskView | null) => {
    const ids = task && task.root_message !== threadId ? [threadId, task.root_message] : [threadId];
    return groupThreadRunSignals(props.group, ids);
  };
  const liveActivity = (summary: ThreadSummary): TaskLiveActivity | null => {
    if (uncertain()) return null;
    const id = summary.thread.id;
    const task = boundTask(id);
    const runSignals = runSignalsFor(id, task);
    const waiting = waitingEntry(id) !== undefined || runSignals.waiting;
    const activeRun = (task !== null && task.active_run !== null) || runSignals.running;
    const procs = runningProcesses(id);
    if (!waiting && !activeRun && procs === 0 && props.processesReady === false) {
      return null;
    }
    return deriveTaskLiveActivity({
      waiting,
      threadStatus: summary.status,
      background: summary.background,
      activeRun,
      runningProcesses: procs,
      nextWakeAt: summary.next_wake_at,
    });
  };
  const threadIsLive = (summary: ThreadSummary): boolean => {
    if (uncertain()) return false;
    const id = summary.thread.id;
    const task = boundTask(id);
    const runSignals = runSignalsFor(id, task);
    const runWaiting = runSignals.waiting || summary.status === "waiting";
    return (
      threadHasLiveWork(summary, runningProcesses(id)) ||
      (!runWaiting && ((task !== null && task.active_run !== null) || runSignals.running))
    );
  };
  const isNotRunningTaskThread = (summary: ThreadSummary): boolean => {
    const task = boundTask(summary.thread.id);
    if (task === null || !isActiveTaskState(task.state)) return false;
    const activity = liveActivity(summary);
    if (activity === null) return false;
    const lastActivity = summary.thread.latest?.at ?? summary.thread.last_activity;
    return isLiveInfoNotRunning(task, { activity, lastActivity }, now());
  };
  const unreadCount = createMemo(() => Object.keys(props.unreadThreads ?? {}).length);

  const sinksToBottom = (summary: ThreadSummary): boolean => {
    const id = summary.thread.id;
    if (waitingEntry(id) !== undefined || isUnread(id)) return false;
    const task = sinkTaskByThread().get(id);
    return task !== undefined && (task.state === "completed" || task.state === "canceled");
  };
  const sortedThreads = createMemo(() =>
    [...props.threads].sort((left, right) => {
      const leftSinks = sinksToBottom(left);
      const rightSinks = sinksToBottom(right);
      if (leftSinks !== rightSinks) return leftSinks ? 1 : -1;
      return compareThreadsByLastMessage(left, right);
    }),
  );
  const archivedSorted = createMemo(() =>
    [...(props.archivedThreads ?? [])].sort(compareThreadsByLastMessage),
  );
  const archivedReady = () =>
    props.archivedLoaded ??
    (props.archivedThreads !== undefined || props.onLoadArchived === undefined);
  createEffect(
    () => filter(),
    (kind) => {
      if (kind === "archived") void props.onLoadArchived?.();
    },
  );
  const matches = (summary: ThreadSummary, kind: DirectoryFilter): boolean => {
    const id = summary.thread.id;
    if (kind === "all") return true;
    if (kind === "archived") return false;
    if (kind === "waiting") return waitingEntry(id) !== undefined;
    if (kind === "not_running") return isNotRunningTaskThread(summary);
    if (kind === "working") return threadIsLive(summary);
    if (kind === "unread") return isUnread(id);
    if (kind === "mine") {
      return summary.thread.participants.some((participant) => participant.id === props.accountId);
    }
    return (props.drafts?.[id] ?? "").trim() !== "";
  };
  const visibleThreads = createMemo(() =>
    filter() === "archived"
      ? archivedSorted()
      : sortedThreads().filter((summary) => matches(summary, filter())),
  );
  const filterLabel = (kind: DirectoryFilter): string => {
    switch (kind) {
      case "all":
        return t("group.directory.all");
      case "waiting":
        return t("group.directory.waiting");
      case "not_running":
        return t("group.directory.notRunning");
      case "working":
        return t("group.directory.working");
      case "unread":
        return t("group.directory.unread");
      case "mine":
        return t("group.directory.mine");
      case "draft":
        return t("group.directory.draft");
      case "archived":
        return t("group.directory.archived");
    }
  };
  const countFor = (kind: DirectoryFilter) =>
    kind === "archived"
      ? archivedSorted().length
      : sortedThreads().filter((summary) => matches(summary, kind)).length;
  const waitingCount = createMemo(() => countFor("waiting"));
  const notRunningCount = createMemo(() => countFor("not_running"));
  const sheetFilters = createMemo(() =>
    FILTERS.filter(
      (kind) => kind !== "not_running" || notRunningCount() > 0 || filter() === "not_running",
    ),
  );
  const filterHost = () => (groupPhone() ? props.filterMount : undefined);

  function clearFilter(): void {
    setFilter("all");
    queueMicrotask(() => {
      if (filterTrigger?.isConnected) filterTrigger.focus({ preventScroll: true });
    });
  }

  function rememberOpen(): void {
    savedScrollTop = bodyEl?.scrollTop ?? 0;
    openOrder = [...(bodyEl?.querySelectorAll<HTMLButtonElement>("[data-thread-id]") ?? [])]
      .map((row) => row.dataset.threadId ?? "")
      .filter((id) => id !== "");
  }

  createEffect(
    () => props.restoreFocus ?? null,
    (wanted) => {
      if (wanted === null) {
        lastRestored = null;
        return;
      }
      if (wanted === lastRestored) return;
      lastRestored = wanted;
      queueMicrotask(() => {
        if (!bodyEl?.isConnected) return;
        if (bodyEl) bodyEl.scrollTop = savedScrollTop;
        const rows = [...bodyEl.querySelectorAll<HTMLButtonElement>("[data-thread-id]")];
        const byId = (id: string) => rows.find((row) => row.dataset.threadId === id);
        let target = byId(wanted);
        if (!target) {
          const order =
            openOrder.length > 0 ? openOrder : rows.map((row) => row.dataset.threadId ?? "");
          const index = order.indexOf(wanted);
          if (index >= 0) {
            for (let offset = 1; offset < order.length; offset += 1) {
              const before = order[index - offset];
              const after = order[index + offset];
              const found =
                (before !== undefined ? byId(before) : undefined) ??
                (after !== undefined ? byId(after) : undefined);
              if (found) {
                target = found;
                break;
              }
            }
          }
        }
        if (target) target.focus({ preventScroll: true });
        else if (filterTrigger?.isConnected) filterTrigger.focus({ preventScroll: true });
        props.onFocusRestored?.();
      });
    },
  );

  const rowTime = (summary: ThreadSummary) => {
    const value = threadTimeValue(summary);
    const date = new Date(value);
    if (Number.isNaN(date.getTime())) return "";
    return isToday(date) ? timeOfDay(value) : dayLabel(value, locale());
  };
  const localizedPreview = (raw: string) => {
    const copy = localizedFailureCopy(raw, undefined, locale());
    return copy === null ? raw : t(copy.key, copy.params);
  };
  const rowTitle = (summary: ThreadSummary) =>
    boundTask(summary.thread.id)?.title?.trim() ||
    plainPreview(localizedPreview(summary.thread.preview));
  const waitingPrompt = (summary: ThreadSummary): string => {
    const entry = waitingEntry(summary.thread.id);
    if (entry === undefined) return "";
    const prompt = entry.prompt?.trim();
    if (prompt) return localizedPreview(prompt);
    return plainPreview(localizedPreview(summary.thread.latest?.preview ?? "")).trim();
  };
  const mobileRowTitle = (summary: ThreadSummary): string => {
    const raw = rowTitle(summary).trim();
    if (waitingEntry(summary.thread.id) !== undefined) {
      const question = plainPreview(localizedPreview(waitingPrompt(summary))).trim();
      if (raw === "" || raw === question) return t("group.threads.label");
    }
    return raw;
  };
  const authorName = (author: Author) =>
    author.kind === "bot"
      ? (props.bots.find((bot) => bot.id === author.id)?.name ?? t("group.member"))
      : author.id === props.accountId
        ? t("group.directory.me")
        : (props.users.find((user) => user.id === author.id)?.display_name ?? t("group.member"));
  const rowAvatar = (summary: ThreadSummary): RowAvatar | null => {
    const author: Author | null = threadLastMessage(summary).author;
    if (!author) return null;
    if (author.kind === "bot") {
      const bot = props.bots.find((known) => known.id === author.id);
      return {
        kind: "bot",
        name: bot?.name ?? t("group.member"),
        picture: bot?.picture ?? null,
      };
    }
    const user = props.users.find((known) => known.id === author.id);
    return { kind: "user", name: user?.display_name ?? t("group.member") };
  };
  const taskStateWord = (
    task: TaskView,
    activity: TaskLiveActivity | null,
    summary: ThreadSummary,
  ): string => {
    switch (task.state) {
      case "draft":
      case "waiting":
      case "ready":
        return t("boards.lane.todo");
      case "claimed":
      case "in_progress": {
        if (activity === "failed") return t("boards.task.failed");
        if (activity === "idle") {
          const lastActivity = summary.thread.latest?.at ?? summary.thread.last_activity;
          if (isLiveInfoNotRunning(task, { activity, lastActivity }, now())) {
            const age = taskStalledAge(lastActivity, now(), locale());
            return age ? t("boards.task.notRunningAt", { time: age }) : t("boards.task.notRunning");
          }
        }
        return t("boards.lane.doing");
      }
      case "blocked":
        return t("group.directory.taskBlocked");
      case "failed":
        return t("task.state.failed");
      case "completed":
        return t("boards.lane.done");
      default:
        return "";
    }
  };
  const taskDanger = (task: TaskView) => task.state === "blocked" || task.state === "failed";
  const taskExceptionWord = (task: TaskView | null): string => {
    if (task?.state === "blocked") return t("group.directory.taskBlocked");
    if (task?.state === "failed") return t("task.state.failed");
    return "";
  };
  const taskSuppressDoing = (
    task: TaskView,
    live: boolean,
    failedSignal: boolean,
    activity: TaskLiveActivity | null,
  ) => (live || failedSignal || activity === null) && isActiveTaskState(task.state);

  const filterButton = () => (
    <button
      ref={(element) => {
        if (element) filterTrigger = element;
      }}
      type="button"
      class="group-reading__filter"
      aria-label={t("task.filter.entry")}
      aria-haspopup="dialog"
      aria-expanded={filterOpen() ? "true" : "false"}
      onClick={() => setFilterOpen(true)}
    >
      <Icon name="filter" size="sm" />
      <span class="group-reading__filter-label">{t("task.filter.entry")}</span>
    </button>
  );

  function accessibleRowLabel(summary: ThreadSummary): string {
    const id = summary.thread.id;
    const entry = waitingEntry(id);
    const task = boundTask(id);
    const live = threadIsLive(summary);
    const tone = uncertain() ? null : threadBackgroundTone(summary);
    const activity = liveActivity(summary);
    const failedSignal =
      !entry && !live && tone === null && activity === "failed" && task?.state !== "failed";
    const draft = (props.drafts?.[id] ?? "").trim();
    const last = threadLastMessage(summary);
    const parts = [
      isUnread(id) ? t("group.threads.newReplies") : "",
      entry ? t(WAITING_KIND_KEYS[entry.kind]) : "",
      entry ? waitingPrompt(summary) : "",
      !entry && live ? t("group.directory.working") : "",
      !entry && !live && tone === "waiting" ? t("chat.background.status.waiting") : "",
      !entry && !live && tone === "queued" ? t("chat.background.status.queued") : "",
      failedSignal ? t("boards.task.failed") : "",
      !entry && task && !failedSignal
        ? taskSuppressDoing(task, live, failedSignal, activity)
          ? t("group.directory.task")
          : t("group.directory.taskState", { state: taskStateWord(task, activity, summary) })
        : "",
      draft ? t("group.threads.draft") : "",
      runningCoding(id) > 0 ? t("chat.coding.count", { count: runningCoding(id) }) : "",
      rowTitle(summary),
      // The accessible row label carries the same localized preview as the
      // visible latest line, so screen readers never hear the raw failure text.
      plainPreview(localizedPreview(last.preview)),
    ].filter((part) => part !== "");
    return parts.join(" · ");
  }

  function mobileAccessibleRowLabel(summary: ThreadSummary): string {
    const id = summary.thread.id;
    const entry = waitingEntry(id);
    const title = mobileRowTitle(summary);
    const timeLabel = t("group.directory.lastMessageAria", {
      time: dateTimeLabel(threadTimeValue(summary)),
    });
    if (entry !== undefined) {
      return [
        t(WAITING_KIND_KEYS[entry.kind]),
        isUnread(id) ? t("group.threads.newReplies") : "",
        title,
        timeLabel,
      ]
        .filter((part) => part !== "")
        .join(" · ");
    }
    const task = boundTask(id);
    const live = threadIsLive(summary);
    const tone = uncertain() ? null : threadBackgroundTone(summary);
    const activity = liveActivity(summary);
    const failedSignal =
      !live && tone === null && activity === "failed" && task?.state !== "failed";
    const draft = (props.drafts?.[id] ?? "").trim();
    const last = threadLastMessage(summary);
    const preview = plainPreview(localizedPreview(last.preview)).trim();
    const previewFallback =
      preview || (summary.thread.reply_count === 0 ? t("group.directory.noReplies") : "");
    const sameFirstMessage =
      !task?.title?.trim() &&
      summary.thread.latest == null &&
      summary.thread.reply_count === 0 &&
      preview !== "" &&
      preview === title;
    const parts = [
      isUnread(id) ? t("group.threads.newReplies") : "",
      live ? t("group.directory.working") : "",
      !live && tone === "waiting" ? t("chat.background.status.waiting") : "",
      !live && tone === "queued" ? t("chat.background.status.queued") : "",
      failedSignal ? t("boards.task.failed") : "",
      task && !failedSignal
        ? taskSuppressDoing(task, live, failedSignal, activity)
          ? t("group.directory.task")
          : t("group.directory.taskState", { state: taskStateWord(task, activity, summary) })
        : "",
      draft ? t("group.threads.draft") : "",
      runningCoding(id) > 0 ? t("chat.coding.count", { count: runningCoding(id) }) : "",
      title,
      last.author ? authorName(last.author) : "",
      sameFirstMessage ? "" : previewFallback,
      timeLabel,
    ].filter((part) => part !== "");
    return parts.join(" · ");
  }

  function Row(row: { summary: ThreadSummary }) {
    const summary = row.summary;
    const id = () => summary.thread.id;
    const task = () => boundTask(id());
    const entry = () => waitingEntry(id());
    const unread = () => isUnread(id());
    const selected = () => props.activeThreadId === id();
    const last = () => threadLastMessage(summary);
    const draft = () => (props.drafts?.[id()] ?? "").trim();
    const title = () => rowTitle(summary);
    const avatar = () => rowAvatar(summary);
    const coding = () => runningCoding(id());
    const live = () => threadIsLive(summary);
    const tone = () => (uncertain() ? null : threadBackgroundTone(summary));
    const activity = () => liveActivity(summary);
    const request = () => {
      const current = entry();
      if (current === undefined) return null;
      const prompt = waitingPrompt(summary);
      return {
        label: t(WAITING_KIND_KEYS[current.kind]),
        prompt,
      };
    };
    const signalTone = () => (live() ? "running" : tone());
    const failedSignal = () =>
      request() === null &&
      signalTone() === null &&
      activity() === "failed" &&
      task()?.state !== "failed";
    const previewText = () => {
      const text = plainPreview(localizedPreview(last().preview)).trim();
      if (text) return text;
      return summary.thread.reply_count === 0 ? t("group.directory.noReplies") : "";
    };
    const mobileTitle = () => mobileRowTitle(summary);
    const sameFirstMessage = () => {
      const text = previewText();
      return (
        !task()?.title?.trim() &&
        summary.thread.latest == null &&
        summary.thread.reply_count === 0 &&
        text !== "" &&
        text === mobileTitle()
      );
    };
    const trailing = (): {
      kind: "exception" | "draft" | "working" | "task";
      word?: string;
    } | null => {
      const taskWord = taskExceptionWord(task());
      if (failedSignal() || taskWord !== "") {
        return {
          kind: "exception",
          word: failedSignal() ? t("boards.task.failed") : taskWord,
        };
      }
      if (draft() !== "" && filter() !== "draft") return { kind: "draft" };
      if (live() && filter() !== "working") return { kind: "working" };
      const current = task();
      if (current !== null && isActiveTaskState(current.state) && activity() !== null) {
        return { kind: "task" };
      }
      return null;
    };
    const taskStalled = () => {
      const current = task();
      if (current === null) return false;
      if (activity() !== "idle") return false;
      const lastActivity = summary.thread.latest?.at ?? summary.thread.last_activity;
      return isLiveInfoNotRunning(current, { activity: "idle", lastActivity }, now());
    };
    const stalledTaskPill = () => trailing()?.kind === "task" && taskStalled();
    const taskText = () => {
      const current = task();
      if (current === null) return "";
      if (taskSuppressDoing(current, live(), failedSignal(), activity())) {
        return t("group.directory.task");
      }
      return t("group.directory.taskState", {
        state: taskStateWord(current, activity(), summary),
      });
    };
    const hasSignal = () =>
      request() !== null ||
      signalTone() !== null ||
      failedSignal() ||
      coding() > 0 ||
      task() !== null ||
      draft() !== "";
    const rowClass = () =>
      [
        "group-threads__row",
        unread() ? "is-unread" : "",
        entry() !== undefined ? "is-waiting" : "",
        selected() ? "is-selected" : "",
      ]
        .filter(Boolean)
        .join(" ");

    const legacyBody = () => (
      <span class="group-threads__row-body">
        <span class="group-threads__title-row">
          <span class="group-threads__title">
            <Show when={unread()}>
              <span class="group-threads__dot" aria-hidden="true" />
            </Show>
            {title()}
          </span>
          <time class="group-threads__time" datetime={threadTimeValue(summary)}>
            <span class="sr-only">
              {t("group.directory.lastMessageAria", {
                time: dateTimeLabel(threadTimeValue(summary)),
              })}
            </span>
            {rowTime(summary)}
          </time>
        </span>
        <span class="group-threads__latest">
          <Show when={avatar()}>
            {(face) => (
              <span class="group-threads__avatar" aria-hidden="true">
                <RowAvatarFace avatar={face()} />
              </span>
            )}
          </Show>
          <Show when={last().author}>
            {(author) => <span class="group-threads__latest-author">{authorName(author())}</span>}
          </Show>
          <span class="group-threads__latest-text">{previewText()}</span>
        </span>
        <Show when={hasSignal()}>
          <span class="group-threads__signal">
            <Show
              when={request()}
              fallback={
                <>
                  <Show when={signalTone()}>
                    {(state) => (
                      <span class="group-threads__work">
                        <Icon name={state() === "running" ? "play" : "clock"} size="sm" />
                        <span>
                          {state() === "running"
                            ? t("group.directory.working")
                            : state() === "waiting"
                              ? t("chat.background.status.waiting")
                              : t("chat.background.status.queued")}
                        </span>
                      </span>
                    )}
                  </Show>
                  <Show when={failedSignal()}>
                    <span class="group-threads__work group-threads__work--danger">
                      <Icon name="alert" size="sm" />
                      <span>{t("boards.task.failed")}</span>
                    </span>
                  </Show>
                  <Show when={coding() > 0}>
                    <span class="group-threads__coding">
                      <Icon name="coding" size="sm" />
                      <span>{coding()}</span>
                    </span>
                  </Show>
                  <Show when={failedSignal() ? null : task()}>
                    {(current) => (
                      <span
                        class={`group-threads__task${taskDanger(current()) ? " group-threads__task--danger" : ""}`}
                      >
                        <Icon name={taskStalled() ? "clock" : "tasks"} size="sm" />
                        <span>{taskText()}</span>
                      </span>
                    )}
                  </Show>
                  <Show when={draft() !== ""}>
                    <span class="group-threads__draft">{t("group.threads.draft")}</span>
                  </Show>
                </>
              }
            >
              {(request) => (
                <span class="group-threads__request">
                  <Icon name="shield" size="sm" />
                  <span class="group-threads__request-text">
                    <span class="group-threads__request-word">{request().label}</span>
                    <Show when={request().prompt}>{(prompt) => <span> · {prompt()}</span>}</Show>
                  </span>
                </span>
              )}
            </Show>
          </span>
        </Show>
      </span>
    );

    const phoneBody = () => (
      <span class="group-threads__row-body">
        <span class="group-threads__title-row">
          <Show when={unread()}>
            <span class="group-threads__dot" aria-hidden="true" />
          </Show>
          <span class="group-threads__title">{mobileTitle()}</span>
          <time class="group-threads__time" datetime={threadTimeValue(summary)}>
            <span class="sr-only">
              {t("group.directory.lastMessageAria", {
                time: dateTimeLabel(threadTimeValue(summary)),
              })}
            </span>
            {rowTime(summary)}
          </time>
        </span>
        <Show
          when={entry()}
          fallback={
            <span class="group-threads__byline">
              <span
                class={`group-threads__latest${
                  sameFirstMessage() ? " group-threads__latest--sole" : ""
                }`}
                data-thread-latest="true"
              >
                <Show when={avatar()}>
                  {(face) => (
                    <span class="group-threads__avatar" aria-hidden="true">
                      <RowAvatarFace avatar={face()} />
                    </span>
                  )}
                </Show>
                <Show when={last().author}>
                  {(author) => (
                    <span class="group-threads__latest-author">{authorName(author())}</span>
                  )}
                </Show>
                <Show when={!sameFirstMessage()}>
                  <span class="group-threads__latest-text" data-thread-preview="true">
                    {previewText()}
                  </span>
                </Show>
              </span>
              <Show when={trailing()}>
                {(signal) => (
                  <Show
                    when={signal().kind === "exception"}
                    fallback={
                      <Show
                        when={signal().kind === "draft"}
                        fallback={
                          <Show
                            when={signal().kind === "working"}
                            fallback={
                              <span
                                class="group-threads__signal group-threads__task"
                                data-thread-signal="task"
                              >
                                <Icon name={taskStalled() ? "clock" : "tasks"} size="sm" />
                                <span>{taskText()}</span>
                              </span>
                            }
                          >
                            <span
                              class="group-threads__signal group-threads__work"
                              data-thread-signal="working"
                            >
                              <Spinner size="sm" />
                              <span>{t("group.directory.working")}</span>
                            </span>
                          </Show>
                        }
                      >
                        <span
                          class="group-threads__signal group-threads__draft"
                          data-thread-signal="draft"
                        >
                          <Icon name="edit" size="sm" />
                          <span>{t("group.threads.draft")}</span>
                        </span>
                      </Show>
                    }
                  >
                    <span
                      class="group-threads__signal group-threads__signal--danger"
                      data-thread-signal="exception"
                    >
                      <Show when={failedSignal()}>
                        <Icon name="alert" size="sm" />
                      </Show>
                      {signal().word}
                    </span>
                  </Show>
                )}
              </Show>
            </span>
          }
        >
          {(item) => (
            <span class="group-threads__request" data-thread-request="true">
              <Icon name={WAITING_ICONS[item().kind]} size="sm" />
              <span>{t(WAITING_KIND_KEYS[item().kind])}</span>
            </span>
          )}
        </Show>
      </span>
    );

    return (
      <li>
        <button
          class={rowClass()}
          type="button"
          data-thread-id={id()}
          data-thread-unread={unread() ? "true" : undefined}
          data-thread-status={summary.status}
          data-thread-stalled={stalledTaskPill() ? "true" : undefined}
          aria-current={selected() ? "true" : undefined}
          aria-label={
            groupPhone() ? mobileAccessibleRowLabel(summary) : accessibleRowLabel(summary)
          }
          onClick={() => {
            rememberOpen();
            props.onOpen(id());
          }}
          onContextMenu={(event) => {
            if (groupPhone()) return;
            if (shouldYieldToNativeContextMenu(event)) return;
            event.preventDefault();
            openRowMenu(id(), event.currentTarget, {
              x: event.clientX,
              y: event.clientY,
            });
          }}
          onKeyDown={(event) => {
            if (groupPhone()) return;
            if (!isContextMenuKey(event)) return;
            event.preventDefault();
            openRowMenu(id(), event.currentTarget, null);
          }}
        >
          <Show when={groupPhone()} fallback={legacyBody()}>
            {phoneBody()}
          </Show>
        </button>
      </li>
    );
  }

  return (
    <section
      class="group-threads"
      tabindex="-1"
      aria-label={t("group.threads.title", { name: props.group.name })}
    >
      <CopyLinkFeedback
        controller={copyLinkFeedback}
        copiedLabel={t("page.link.copied")}
        class="group-threads__copy-feedback"
      />
      <Show keyed when={rowMenu()}>
        {(menu) => (
          <MenuPanel
            open={true}
            anchor={menu.anchor}
            point={menu.point}
            label={t("chat.more")}
            align="start"
            minWidth={160}
            maxWidth={240}
            class="group-threads__row-menu"
            onClose={() => setRowMenu(null)}
          >
            <MenuItem
              icon="link"
              label={t("page.link.copy")}
              data-thread-action="copy-link"
              onSelect={() => copyRowLink(menu.threadId)}
            />
          </MenuPanel>
        )}
      </Show>
      <Show when={props.loaded}>
        <Show
          when={groupPhone()}
          fallback={
            <Show
              when={
                props.threads.length > 0 || filter() !== "all" || props.onLoadArchived !== undefined
              }
            >
              <div class="group-reading__bar" data-reading-bar>
                <Show
                  when={filter() !== "all"}
                  fallback={
                    <span class="group-reading__order">{t("group.directory.newestFirst")}</span>
                  }
                >
                  <button
                    type="button"
                    class="group-reading__choice group-reading__choice--current"
                    aria-label={
                      filter() === "archived"
                        ? `${filterLabel(filter())} · ${t("group.directory.clearFilter")}`
                        : `${filterLabel(filter())} ${countFor(filter())} · ${t("group.directory.clearFilter")}`
                    }
                    onClick={clearFilter}
                  >
                    <span>{filterLabel(filter())}</span>
                    <Show when={filter() !== "archived"}>
                      <span class="group-reading__count">{countFor(filter())}</span>
                    </Show>
                    <Icon name="x" size="sm" />
                  </button>
                </Show>
                <div class="group-reading__actions">
                  <Show when={filter() === "all" && waitingCount() > 0}>
                    <button
                      type="button"
                      class="group-reading__choice group-reading__choice--waiting"
                      aria-label={`${t("group.directory.waiting")} ${waitingCount()}`}
                      onClick={() => setFilter("waiting")}
                    >
                      <Icon name="shield" size="sm" />
                      <span>{t("group.directory.waiting")}</span>
                      <span class="group-reading__count">{waitingCount()}</span>
                    </button>
                  </Show>
                  <Show when={filter() === "all" && notRunningCount() > 0}>
                    <button
                      type="button"
                      class="group-reading__choice group-reading__choice--idle"
                      aria-label={`${t("group.directory.notRunning")} ${notRunningCount()}`}
                      onClick={() => setFilter("not_running")}
                    >
                      <Icon name="clock" size="sm" />
                      <span>{t("group.directory.notRunning")}</span>
                      <span class="group-reading__count">{notRunningCount()}</span>
                    </button>
                  </Show>
                  {filterButton()}
                </div>
              </div>
            </Show>
          }
        >
          <Show when={filter() !== "all" || waitingCount() > 0 || notRunningCount() > 0}>
            <div class="group-reading__bar" data-reading-bar>
              <div class="group-reading__actions">
                <Show
                  when={filter() !== "all"}
                  fallback={
                    <>
                      <Show when={waitingCount() > 0}>
                        <button
                          type="button"
                          class="group-reading__choice group-reading__choice--waiting"
                          aria-label={`${t("group.directory.waiting")} ${waitingCount()}`}
                          onClick={() => setFilter("waiting")}
                        >
                          <span class="group-reading__choice-face">
                            <Icon name="inbox" size="sm" />
                            <span>{t("group.directory.waiting")}</span>
                            <span class="group-reading__count">{waitingCount()}</span>
                          </span>
                        </button>
                      </Show>
                      <Show when={notRunningCount() > 0}>
                        <button
                          type="button"
                          class="group-reading__choice group-reading__choice--idle"
                          aria-label={`${t("group.directory.notRunning")} ${notRunningCount()}`}
                          onClick={() => setFilter("not_running")}
                        >
                          <span class="group-reading__choice-face">
                            <Icon name="clock" size="sm" />
                            <span>{t("group.directory.notRunning")}</span>
                            <span class="group-reading__count">{notRunningCount()}</span>
                          </span>
                        </button>
                      </Show>
                    </>
                  }
                >
                  <button
                    type="button"
                    class="group-reading__choice group-reading__choice--current"
                    aria-label={
                      filter() === "archived"
                        ? `${filterLabel(filter())} · ${t("group.directory.clearFilter")}`
                        : `${filterLabel(filter())} ${countFor(filter())} · ${t("group.directory.clearFilter")}`
                    }
                    onClick={clearFilter}
                  >
                    <span class="group-reading__choice-face">
                      <span>{filterLabel(filter())}</span>
                      <Show when={filter() !== "archived"}>
                        <span class="group-reading__count">{countFor(filter())}</span>
                      </Show>
                      <Icon name="x" size="sm" />
                    </span>
                  </button>
                </Show>
                <Show when={!filterHost()}>{filterButton()}</Show>
              </div>
            </div>
          </Show>
          <Show
            when={
              !filterHost() && filter() === "all" && waitingCount() === 0 && notRunningCount() === 0
            }
          >
            <div class="group-reading__actions group-reading__actions--fallback">
              {filterButton()}
            </div>
          </Show>
        </Show>
        <Show when={filterHost()}>
          {(host) => <Portal mount={host()}>{filterButton()}</Portal>}
        </Show>
      </Show>
      <div class="group-threads__body" data-reading-body ref={bodyEl}>
        <Show when={filter() === "archived" ? props.archivedError : props.error}>
          {(said) => (
            <Banner
              tone="error"
              retryLabel={t("group.threads.retry")}
              onRetry={() => {
                if (filter() === "archived") void props.onLoadArchived?.(true);
                else props.onRetry();
              }}
              class="group-threads__error"
            >
              {said()}
            </Banner>
          )}
        </Show>
        <Show
          when={
            filter() === "archived"
              ? !archivedReady() && !props.archivedError && props.archivedLoading !== false
              : !props.loaded && !props.error && props.loading
          }
        >
          <p class="group-threads__empty" role="status">
            {t("common.loading")}
          </p>
        </Show>
        <Show
          when={
            filter() === "archived"
              ? archivedReady() && !props.archivedError
              : props.loaded && !props.error
          }
        >
          <Show when={visibleThreads().length === 0}>
            <div class="group-threads__empty" data-reading-empty>
              <p>
                {filter() === "all"
                  ? t("group.threads.empty")
                  : filter() === "waiting"
                    ? t("group.directory.noRequests")
                    : filter() === "archived"
                      ? t("group.directory.noArchived")
                      : t("group.directory.noMatches")}
              </p>
              <Show when={filter() !== "all"}>
                <Button variant="quiet" size="sm" onClick={clearFilter}>
                  {t("group.directory.clearFilter")}
                </Button>
              </Show>
              <Show when={filter() === "all" && props.onLoadArchived !== undefined}>
                <Button variant="quiet" size="sm" onClick={() => setFilter("archived")}>
                  {t("boards.lane.viewArchived")}
                </Button>
              </Show>
            </div>
          </Show>
        </Show>
        <Show when={visibleThreads().length > 0}>
          <ul class="group-threads__list">
            <For each={visibleThreads()}>{(summary) => <Row summary={summary} />}</For>
          </ul>
        </Show>
      </div>
      <Show when={filterOpen()}>
        <DialogShell
          title={t("task.filter.entry")}
          closeLabel={t("common.close")}
          size="sm"
          onClose={() => setFilterOpen(false)}
          restoreFocus={() => filterTrigger}
          class="group-reading__sheet"
        >
          <div class="group-reading__options">
            <For each={sheetFilters()}>
              {(kind) => (
                <button
                  type="button"
                  class="group-reading__option"
                  data-group-start={
                    kind === "waiting" || kind === "unread" || kind === "archived"
                      ? "true"
                      : undefined
                  }
                  aria-pressed={filter() === kind ? "true" : "false"}
                  onClick={() => {
                    setFilter(kind);
                    setFilterOpen(false);
                  }}
                >
                  <span class="group-reading__option-mark" aria-hidden="true">
                    <Show when={filter() === kind}>
                      <Icon name="check" size="sm" />
                    </Show>
                  </span>
                  <span class="group-reading__option-label">{filterLabel(kind)}</span>
                  <Show when={kind !== "archived"}>
                    <span class="group-reading__count">{countFor(kind)}</span>
                  </Show>
                </button>
              )}
            </For>
            <Show when={unreadCount() > 0 && props.onMarkAllRead}>
              <button
                type="button"
                class="group-reading__option group-reading__option--read"
                onClick={() => {
                  props.onMarkAllRead?.();
                  setFilterOpen(false);
                }}
              >
                <span class="group-reading__option-label">{t("group.threads.markAllRead")}</span>
              </button>
            </Show>
          </div>
        </DialogShell>
      </Show>
    </section>
  );
}
