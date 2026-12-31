import {
  createEffect,
  createMemo,
  createSignal,
  createUniqueId,
  For,
  onCleanup,
  onSettled,
  Show,
} from "solid-js";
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
import { locale, type MessageKey, t } from "@/shared/i18n";
import {
  openNeeds,
  taskDisplayTitle,
  taskStateLabelKey,
  unknownNeeds,
  WAITING_KIND_KEYS,
} from "@/shared/lib/domain";
import { dayLabel, isToday, plainPreview, timeOfDay } from "@/shared/lib/format";
import { createMediaQuery, useReducedMotion } from "@/shared/lib/interaction";
import Avatar from "@/shared/ui/Avatar";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import DialogShell from "@/shared/ui/DialogShell";
import Icon from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import { MenuItem, MenuPanel } from "@/shared/ui/Menu";
import type { ThreadWaiting } from "../model/threadWaiting";
import "./GroupThreads.css";

export type DirectoryFilter = "all" | "waiting" | "mine" | "draft" | "unread";
export type GroupReadingKey =
  "direct" | "unread" | "attention" | "doing" | "todo" | "recent" | "done";

export interface GroupReadingSection {
  key: GroupReadingKey;
  items: ThreadSummary[];
}

export interface GroupReadingInput {
  threads: readonly ThreadSummary[];
  filter: DirectoryFilter;
  accountId?: string;
  drafts?: Record<string, string>;
  unreadThreads?: Record<string, UnreadThreadSummary>;
  waitingByThread?: ReadonlyMap<string, ThreadWaiting>;
  taskOf?: (threadId: string) => TaskView | null;
  codingRunningOf?: (threadId: string) => number;
}

const READING_ORDER: readonly GroupReadingKey[] = [
  "direct",
  "unread",
  "attention",
  "doing",
  "todo",
  "recent",
  "done",
];

const SECTION_LABEL: Record<GroupReadingKey, MessageKey> = {
  direct: "group.directory.waiting",
  unread: "group.threads.newReplies",
  attention: "boards.lane.attention",
  doing: "boards.lane.doing",
  todo: "boards.lane.todo",
  recent: "group.reading.recent",
  done: "boards.lane.done",
};

const SECTION_ICON: Partial<
  Record<GroupReadingKey, "alert" | "play" | "clock" | "message" | "check">
> = {
  attention: "alert",
  doing: "play",
  todo: "clock",
  recent: "message",
  done: "check",
};

// The directory's reading groups: filter first, then stable bands that keep the
// server's last-activity order inside each band. This is a pure projection: a
// Task's state is never rewritten and nothing is persisted.
export function groupReadingSections(input: GroupReadingInput): GroupReadingSection[] {
  const waiting = (id: string) => input.waitingByThread?.has(id) === true;
  const unread = (id: string) => Boolean(input.unreadThreads?.[id]);
  const matches = (summary: ThreadSummary) => {
    const id = summary.thread.id;
    if (input.filter === "waiting") return waiting(id);
    if (input.filter === "mine") {
      return summary.thread.participants.some((participant) => participant.id === input.accountId);
    }
    if (input.filter === "draft") return (input.drafts?.[id] ?? "").trim() !== "";
    if (input.filter === "unread") return unread(id);
    return true;
  };
  const buckets = new Map<GroupReadingKey, ThreadSummary[]>();
  for (const key of READING_ORDER) buckets.set(key, []);
  for (const summary of input.threads) {
    if (!matches(summary)) continue;
    const id = summary.thread.id;
    const task = input.taskOf?.(id) ?? null;
    const state = task?.state;
    const running = input.codingRunningOf?.(id) ?? 0;
    let key: GroupReadingKey;
    if (waiting(id)) key = "direct";
    else if (unread(id)) key = "unread";
    else if (summary.status === "failed" || state === "failed" || state === "blocked") {
      key = "attention";
    } else if (
      summary.status === "working" ||
      running > 0 ||
      state === "in_progress" ||
      state === "claimed"
    ) {
      key = "doing";
    } else if (state === "draft" || state === "waiting" || state === "ready") key = "todo";
    else if (state === "completed") key = "done";
    else key = "recent";
    buckets.get(key)?.push(summary);
  }
  return READING_ORDER.flatMap((key) => {
    const items = buckets.get(key) ?? [];
    return items.length > 0 ? [{ key, items }] : [];
  });
}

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

function SectionSymbol(props: { section: GroupReadingKey }) {
  return (
    <Show
      when={props.section === "direct"}
      fallback={
        <Show
          when={props.section === "unread"}
          fallback={
            <Show when={SECTION_ICON[props.section]}>
              {(icon) => <Icon name={icon()} size="sm" />}
            </Show>
          }
        >
          <span class="group-threads__dot" data-reading-dot="unread" aria-hidden="true" />
        </Show>
      }
    >
      <span
        class="group-threads__dot group-threads__dot--waiting"
        data-reading-dot="direct"
        aria-hidden="true"
      />
    </Show>
  );
}

interface GroupThreadsProps {
  group: Group;
  users: User[];
  bots: Bot[];
  threads: ThreadSummary[];
  tasks?: TaskView[];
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
  // The Thread open beside this list on desktop, for the selected row.
  activeThreadId?: string | null;
  // The Thread the reader just returned from, so its row (or the nearest
  // visible neighbour after a regroup) gets the keyboard back without moving
  // the list's scroll position.
  restoreFocus?: string | null;
  onFocusRestored?: () => void;
}

function nextFrame(callback: () => void): number {
  if (typeof requestAnimationFrame === "function") return requestAnimationFrame(() => callback());
  return window.setTimeout(callback, 0) as unknown as number;
}

function cancelFrame(id: number): void {
  if (typeof cancelAnimationFrame === "function") cancelAnimationFrame(id);
  else window.clearTimeout(id);
}

// The Group's first-class Threads workbench. The Space owns the base order
// (last_activity_seq DESC); this view groups that order for reading while
// keeping the backend order inside each band, and opens one Thread.
export default function GroupThreads(props: GroupThreadsProps) {
  const instanceId = createUniqueId();
  const [filter, setFilter] = createSignal<DirectoryFilter>("all");
  const [folded, setFolded] = createSignal<Record<string, boolean>>({});
  const [filterOpen, setFilterOpen] = createSignal(false);
  const [jumpOpen, setJumpOpen] = createSignal(false);
  const [jumpAnchor, setJumpAnchor] = createSignal<HTMLButtonElement>();
  const [currentKey, setCurrentKey] = createSignal<GroupReadingKey | null>(null);
  const reducedMotion = useReducedMotion();
  const groupPhone = createMediaQuery("(max-width: 900px)");
  let bodyEl: HTMLDivElement | undefined;
  let filterTrigger: HTMLButtonElement | undefined;
  let frame = 0;
  let stopListening: (() => void) | undefined;
  const sectionEls = new Map<GroupReadingKey, HTMLElement>();
  let openOrder: string[] = [];
  let savedScrollTop = 0;
  let lastRestored: string | null = null;

  createEffect(
    () => props.group.id,
    (id, previous) => {
      if (previous === undefined || id === previous) return;
      setFilter("all");
      setFolded({});
      setFilterOpen(false);
      setJumpOpen(false);
      setCurrentKey(null);
      openOrder = [];
      savedScrollTop = 0;
      if (bodyEl) bodyEl.scrollTop = 0;
    },
  );

  createEffect(
    () => filter(),
    () => {
      setFolded({});
      setJumpOpen(false);
      setCurrentKey(null);
      if (bodyEl) bodyEl.scrollTop = 0;
      scheduleMeasure();
    },
  );

  onCleanup(() => {
    stopListening?.();
    if (frame !== 0) cancelFrame(frame);
    frame = 0;
    sectionEls.clear();
  });

  const boundTaskByThread = createMemo(() => {
    const map = new Map<string, TaskView>();
    for (const task of props.tasks ?? []) {
      if (task.state === "canceled") continue;
      map.set(task.thread, task);
      map.set(task.root_message, task);
    }
    return map;
  });
  const taskById = createMemo(() => {
    const map = new Map<string, TaskView>();
    for (const task of props.tasks ?? []) map.set(task.task, task);
    return map;
  });
  const boundTask = (threadId: string) => boundTaskByThread().get(threadId) ?? null;
  const waitingEntry = (threadId: string) => props.waitingByThread?.get(threadId);
  const isUnread = (threadId: string) => Boolean(props.unreadThreads?.[threadId]);
  const runningCoding = (threadId: string) => props.codingThread?.(threadId)?.running ?? 0;
  const unreadCount = createMemo(() => Object.keys(props.unreadThreads ?? {}).length);

  const sections = createMemo(() =>
    groupReadingSections({
      threads: props.threads,
      filter: filter(),
      accountId: props.accountId,
      drafts: props.drafts,
      unreadThreads: props.unreadThreads,
      waitingByThread: props.waitingByThread,
      taskOf: (threadId) => boundTask(threadId),
      codingRunningOf: (threadId) => runningCoding(threadId),
    }),
  );

  const filters: DirectoryFilter[] = ["all", "waiting", "mine", "draft", "unread"];
  const filterLabel = (kind: DirectoryFilter) => {
    if (kind === "unread") return t("group.threads.newReplies");
    return t(`group.directory.${kind}`);
  };
  const countFor = (kind: DirectoryFilter) => {
    if (kind === "all") return props.threads.length;
    if (kind === "waiting") {
      return props.threads.filter((summary) => waitingEntry(summary.thread.id) !== undefined)
        .length;
    }
    if (kind === "mine") {
      return props.threads.filter((summary) =>
        summary.thread.participants.some((participant) => participant.id === props.accountId),
      ).length;
    }
    if (kind === "unread") {
      return props.threads.filter((summary) => isUnread(summary.thread.id)).length;
    }
    return props.threads.filter(
      (summary) => (props.drafts?.[summary.thread.id] ?? "").trim() !== "",
    ).length;
  };

  const currentSection = () => {
    const list = sections();
    const active = currentKey();
    return list.find((section) => section.key === active) ?? list[0] ?? null;
  };

  function computeCurrent(): void {
    if (!bodyEl?.isConnected) return;
    const list = sections();
    if (list.length === 0) {
      setCurrentKey(null);
      return;
    }
    const hostRect = bodyEl.getBoundingClientRect();
    const entries: { key: GroupReadingKey; top: number; bottom: number }[] = [];
    for (const section of list) {
      const element = sectionEls.get(section.key);
      if (!element?.isConnected) continue;
      const rect = element.getBoundingClientRect();
      entries.push({
        key: section.key,
        top: rect.top - hostRect.top,
        bottom: rect.bottom - hostRect.top,
      });
    }
    if (entries.length === 0) {
      setCurrentKey(list[0]?.key ?? null);
      return;
    }
    const laidOut =
      entries.some((entry) => entry.top !== 0 || entry.bottom !== 0) || hostRect.height > 0;
    if (!laidOut) {
      setCurrentKey(list[0]?.key ?? null);
      return;
    }
    let selected = list[0]?.key ?? null;
    for (const entry of entries) {
      if (entry.top <= 0.5) selected = entry.key;
    }
    const last = entries[entries.length - 1];
    const atEnd =
      bodyEl.scrollHeight > bodyEl.clientHeight + 1 &&
      bodyEl.scrollTop + bodyEl.clientHeight >= bodyEl.scrollHeight - 2;
    if (atEnd && last && last.bottom > 0.5 && last.top < hostRect.height + 0.5) {
      selected = last.key;
    }
    setCurrentKey(selected);
  }

  function scheduleMeasure(): void {
    if (frame !== 0) return;
    frame = nextFrame(() => {
      frame = 0;
      computeCurrent();
    });
  }

  onSettled(() => {
    if (!bodyEl) return;
    const doc = bodyEl.ownerDocument;
    const onScroll = () => scheduleMeasure();
    const onResize = () => scheduleMeasure();
    const onFonts = () => scheduleMeasure();
    bodyEl.addEventListener("scroll", onScroll, { passive: true });
    window.addEventListener("resize", onResize);
    window.addEventListener("orientationchange", onResize);
    doc.fonts?.addEventListener?.("loadingdone", onFonts);
    void doc.fonts?.ready?.then(() => scheduleMeasure());
    let observer: ResizeObserver | undefined;
    if (typeof ResizeObserver !== "undefined") {
      observer = new ResizeObserver(() => scheduleMeasure());
      observer.observe(bodyEl);
    }
    stopListening = () => {
      observer?.disconnect();
      bodyEl?.removeEventListener("scroll", onScroll);
      window.removeEventListener("resize", onResize);
      window.removeEventListener("orientationchange", onResize);
      doc.fonts?.removeEventListener?.("loadingdone", onFonts);
    };
    computeCurrent();
  });

  createEffect(
    () => ({
      keys: sections()
        .map((section) => `${section.key}:${section.items.length}`)
        .join(","),
      folded: JSON.stringify(folded()),
    }),
    () => scheduleMeasure(),
  );

  function toggleFold(key: GroupReadingKey): void {
    if (key === "direct") return;
    setFolded((current) => ({ ...current, [key]: !current[key] }));
  }

  function jumpTo(key: GroupReadingKey): void {
    setJumpOpen(false);
    if (key !== "direct" && folded()[key]) {
      setFolded((current) => ({ ...current, [key]: false }));
    }
    setCurrentKey(key);
    queueMicrotask(() => {
      const target = sectionEls.get(key);
      if (!target?.isConnected) return;
      target.scrollIntoView?.({
        block: "start",
        behavior: reducedMotion() ? "auto" : "smooth",
      });
      target.querySelector<HTMLButtonElement>(".group-threads__row")?.focus({
        preventScroll: true,
      });
    });
  }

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
        target?.focus({ preventScroll: true });
        props.onFocusRestored?.();
      });
    },
  );

  const rowTime = (summary: ThreadSummary) => {
    const value = summary.thread.latest?.at ?? summary.thread.last_activity;
    const date = new Date(value);
    if (Number.isNaN(date.getTime())) return "";
    return isToday(date) ? timeOfDay(value) : dayLabel(value, locale());
  };
  const rowTitle = (summary: ThreadSummary) =>
    boundTask(summary.thread.id)?.title?.trim() || plainPreview(summary.thread.preview);
  const waitingPrompt = (summary: ThreadSummary): string => {
    const entry = waitingEntry(summary.thread.id);
    if (entry === undefined) return "";
    const prompt = entry.prompt?.trim();
    if (prompt) return prompt;
    return plainPreview(summary.thread.latest?.preview ?? "").trim();
  };
  function attentionCopy(
    summary: ThreadSummary,
  ): { word: string; reason: string; failed: boolean } | null {
    const task = boundTask(summary.thread.id);
    if (task?.state === "failed") {
      const word = t(taskStateLabelKey("failed"));
      const reason = task.state_reason?.trim() || t("boards.task.failed");
      return { word, reason: reason === word ? "" : reason, failed: true };
    }
    if (summary.status === "failed") {
      return { word: t("chat.failed"), reason: "", failed: true };
    }
    if (task?.state === "blocked") {
      const word = t(taskStateLabelKey("blocked"));
      const reason = task.state_reason?.trim() || t("boards.task.blocked");
      return { word, reason: reason === word ? "" : reason, failed: false };
    }
    return null;
  }
  const authorName = (author: Author) =>
    author.kind === "bot"
      ? (props.bots.find((bot) => bot.id === author.id)?.name ?? t("group.member"))
      : (props.users.find((user) => user.id === author.id)?.display_name ?? t("group.member"));
  const rowAvatar = (summary: ThreadSummary): RowAvatar | null => {
    const author: Author | null = summary.thread.latest?.author ?? summary.thread.author;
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

  const sectionHeadingText = (section: GroupReadingSection) =>
    t("group.reading.heading", {
      label: t(SECTION_LABEL[section.key]),
      count: section.items.length,
    });

  const replyLabel = (count: number) =>
    t(count === 1 ? "group.threads.reply.one" : "group.threads.reply.other", { count });

  function rowStateWord(summary: ThreadSummary, sectionKey: GroupReadingKey): string {
    const id = summary.thread.id;
    const task = boundTask(id);
    const entry = waitingEntry(id);
    if (entry !== undefined) return t(WAITING_KIND_KEYS[entry.kind]);
    const attention = attentionCopy(summary);
    if (attention !== null) return attention.word;
    if (task) return t(taskStateLabelKey(task.state));
    if (summary.status === "working") return t("chat.working");
    if (runningCoding(id) > 0) return t("boards.lane.doing");
    if (sectionKey === "attention") return t("boards.lane.attention");
    if (sectionKey === "doing") return t("boards.lane.doing");
    if (sectionKey === "todo") return t("boards.lane.todo");
    if (sectionKey === "done") return t("task.state.completed");
    return "";
  }

  function waitingReason(summary: ThreadSummary): string {
    const task = boundTask(summary.thread.id);
    if (task?.state !== "waiting") return "";
    const byTask = taskById();
    const open = openNeeds(task, byTask);
    const unknown = unknownNeeds(task, byTask);
    const [only] = open;
    if (open.length === 1 && unknown === 0 && only !== undefined) {
      return t("boards.task.waitingOne", {
        title: taskDisplayTitle(only, {}, t("boards.task.untitled")),
      });
    }
    const count = open.length + unknown;
    if (count > 1) return t("boards.task.waitingMany", { count });
    return t("group.reading.prerequisite");
  }

  function rowPrompt(summary: ThreadSummary, sectionKey: GroupReadingKey): string {
    if (waitingEntry(summary.thread.id) !== undefined) return waitingPrompt(summary);
    const task = boundTask(summary.thread.id);
    if (sectionKey === "attention" || task?.state === "failed" || task?.state === "blocked") {
      return attentionCopy(summary)?.reason ?? "";
    }
    if (task?.state === "waiting") return waitingReason(summary);
    return "";
  }

  function accessibleRowLabel(summary: ThreadSummary, sectionKey: GroupReadingKey): string {
    const id = summary.thread.id;
    const direct = waitingEntry(id) !== undefined;
    const unread = isUnread(id) && !direct;
    const parts = [
      unread ? t("group.threads.newReplies") : "",
      rowStateWord(summary, sectionKey),
      rowTitle(summary),
      rowPrompt(summary, sectionKey),
      replyLabel(summary.thread.reply_count),
    ].filter((part) => part !== "");
    if (parts.length === 0) return "";
    const marker = "\u0000";
    const template = t("group.reading.accessibleRow", {
      unread: marker,
      state: marker,
      title: marker,
      prompt: marker,
      replies: marker,
    });
    const separator = template.split(marker)[1] ?? " · ";
    return parts.join(separator);
  }

  function Row(row: { summary: ThreadSummary; sectionKey: GroupReadingKey }) {
    const summary = row.summary;
    const sectionKey = row.sectionKey;
    const id = () => summary.thread.id;
    const task = () => boundTask(id());
    const entry = () => waitingEntry(id());
    const direct = () => entry() !== undefined;
    const unread = () => isUnread(id());
    const selected = () => props.activeThreadId === id();
    const latest = () => summary.thread.latest ?? null;
    const draft = () => (props.drafts?.[id()] ?? "").trim();
    const title = () => rowTitle(summary);
    const avatar = () => rowAvatar(summary);
    const coding = () => props.codingThread?.(id())?.running ?? 0;
    const attention = () => attentionCopy(summary);
    const failed = () =>
      summary.status === "failed" || task()?.state === "failed" || task()?.state === "blocked";
    const working = () =>
      summary.status === "working" ||
      coding() > 0 ||
      task()?.state === "in_progress" ||
      task()?.state === "claimed";
    const doneTask = () => task()?.state === "completed";
    const compact = () => sectionKey === "done";
    const focused = () => direct() || (sectionKey === "doing" && working());
    const twoLines = () => direct() || (sectionKey === "doing" && working());
    const showDoneMark = () => doneTask() && !compact();
    const waitReason = () => (task()?.state === "waiting" ? waitingReason(summary) : "");
    const showAttention = () =>
      sectionKey === "attention" ||
      (failed() && latest() === null && draft() === "" && sectionKey !== "done");
    const showWaiting = () => waitReason() !== "" && (sectionKey === "todo" || latest() === null);
    const showLatest = () => !compact() && !direct() && !showAttention() && !showWaiting();
    const hasLatestLine = () =>
      latest() !== null || draft() !== "" || coding() > 0 || showDoneMark();
    const actionLabel = () => {
      const current = entry();
      return current ? t(WAITING_KIND_KEYS[current.kind]) : "";
    };
    const rowClass = () =>
      [
        "group-threads__row",
        compact() ? "group-threads__row--compact" : "",
        focused() ? "group-threads__row--focused" : "",
        unread() ? "is-unread" : "",
        direct() ? "is-waiting" : "",
        selected() ? "is-selected" : "",
      ]
        .filter(Boolean)
        .join(" ");

    return (
      <li>
        <button
          class={rowClass()}
          type="button"
          data-thread-id={id()}
          data-thread-unread={unread() ? "true" : undefined}
          data-thread-status={summary.status}
          data-reading-group={sectionKey}
          aria-current={selected() ? "true" : undefined}
          aria-label={accessibleRowLabel(summary, sectionKey)}
          onClick={() => {
            rememberOpen();
            props.onOpen(id());
          }}
        >
          <span class="group-threads__row-body">
            <span class="group-threads__title-row">
              <span
                class={`group-threads__preview${twoLines() ? " group-threads__preview--two" : ""}`}
              >
                {title()}
              </span>
              <span class="group-threads__time">{rowTime(summary)}</span>
            </span>
            <Show when={!compact() && direct()}>
              <span
                class={`group-threads__waiting-action${waitingPrompt(summary) === "" ? " group-threads__waiting-action--solo" : ""}`}
              >
                <span class="group-threads__verb">{actionLabel()}</span>
                <Show when={waitingPrompt(summary)}>
                  {(prompt) => <span class="group-threads__question">{prompt()}</span>}
                </Show>
              </span>
            </Show>
            <Show when={!compact() && !direct() && showAttention()}>
              <span
                class={`group-threads__why${attention()?.failed === true || (attention() === null && failed()) ? " group-threads__why--failed" : ""}`}
              >
                <Icon name="alert" size="sm" />
                <span class="group-threads__why-word">
                  {attention()?.word ?? t("boards.lane.attention")}
                </span>
                <Show when={attention()?.reason}>
                  {(reason) => <span class="group-threads__why-text">{reason()}</span>}
                </Show>
              </span>
            </Show>
            <Show when={!compact() && !direct() && !showAttention() && showWaiting()}>
              <span class="group-threads__why">
                <Icon name="clock" size="sm" />
                <span class="group-threads__why-text">{waitReason()}</span>
              </span>
            </Show>
            <Show
              when={!compact() && !direct() && !showAttention() && !showWaiting() && showLatest()}
            >
              <Show when={hasLatestLine()}>
                <span class="group-threads__latest">
                  <Show
                    when={draft() !== ""}
                    fallback={
                      <Show when={latest()}>
                        {(reply) => (
                          <>
                            <Show when={avatar()}>
                              {(face) => (
                                <span
                                  class="group-threads__avatar"
                                  data-reading-avatar
                                  aria-hidden="true"
                                >
                                  <RowAvatarFace avatar={face()} />
                                </span>
                              )}
                            </Show>
                            <span class="group-threads__latest-author">
                              {authorName(reply().author)}
                            </span>
                            <span class="group-threads__latest-text">
                              {plainPreview(reply().preview)}
                            </span>
                          </>
                        )}
                      </Show>
                    }
                  >
                    <span class="group-threads__draft-label">{t("group.threads.draft")}</span>
                    <span class="group-threads__latest-text">{draft()}</span>
                  </Show>
                  <Show when={coding() > 0}>
                    <span class="group-threads__coding">
                      <Icon name="coding" size="sm" />
                      <span>{coding()}</span>
                    </span>
                  </Show>
                  <Show when={showDoneMark()}>
                    <span class="group-threads__mark" data-reading-mark="completed">
                      <Icon name="check" size="xs" />
                      <span>{t(taskStateLabelKey("completed"))}</span>
                    </span>
                  </Show>
                </span>
              </Show>
            </Show>
          </span>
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
      <Show when={props.loaded && (props.threads.length > 0 || filter() !== "all")}>
        <div class="group-reading__bar" data-reading-bar>
          <Show when={currentSection()} fallback={<span class="group-reading__bar-title" />}>
            {(section) => (
              <Show
                when={sections().length > 1}
                fallback={
                  <span class="group-reading__bar-title" data-group={section().key}>
                    <span class="sr-only">{sectionHeadingText(section())}</span>
                    <SectionSymbol section={section().key} />
                    <span class="group-reading__label" aria-hidden="true">
                      {t(SECTION_LABEL[section().key])}
                    </span>
                    <span class="group-reading__count" aria-hidden="true">
                      {section().items.length}
                    </span>
                  </span>
                }
              >
                <button
                  ref={setJumpAnchor}
                  type="button"
                  class="group-reading__jump"
                  data-group={section().key}
                  aria-haspopup="menu"
                  aria-expanded={jumpOpen() ? "true" : "false"}
                  aria-label={t("group.reading.jumpLabel", {
                    label: t(SECTION_LABEL[section().key]),
                    count: section().items.length,
                  })}
                  onClick={() => setJumpOpen((open) => !open)}
                >
                  <SectionSymbol section={section().key} />
                  <span class="group-reading__label">{t(SECTION_LABEL[section().key])}</span>
                  <span class="group-reading__count">{section().items.length}</span>
                  <Icon name="chevron-down" size="sm" class="group-reading__chev" />
                </button>
              </Show>
            )}
          </Show>
          <div class="group-reading__actions">
            <button
              ref={(element) => {
                filterTrigger = element;
              }}
              type="button"
              class={`group-reading__filter${filter() !== "all" ? " group-reading__filter--active" : ""}`}
              aria-haspopup="dialog"
              aria-expanded={filterOpen() ? "true" : "false"}
              onClick={() => setFilterOpen(true)}
            >
              <Icon name="filter" size="sm" />
              <span>{filter() === "all" ? t("task.filter.entry") : t("task.filter.active")}</span>
            </button>
          </div>
        </div>
        <Show when={filter() !== "all"}>
          <div class="group-reading__filterinfo" data-reading-filter-info>
            <button
              type="button"
              class="group-reading__filter-current"
              aria-haspopup="dialog"
              aria-expanded={filterOpen() ? "true" : "false"}
              onClick={() => setFilterOpen(true)}
            >
              <span>{filterLabel(filter())}</span>
              <Icon name="chevron-down" size="sm" />
            </button>
            <IconButton icon="x" size="lg" label={t("task.filter.clear")} onClick={clearFilter} />
          </div>
        </Show>
      </Show>
      <div class="group-threads__body" data-reading-body ref={bodyEl}>
        <Show when={props.error}>
          {(said) => (
            <Banner
              tone="error"
              retryLabel={t("group.threads.retry")}
              onRetry={props.onRetry}
              class="group-threads__error"
            >
              {said()}
            </Banner>
          )}
        </Show>
        <Show when={!props.loaded && !props.error && props.loading}>
          <p class="group-threads__empty" role="status">
            {t("common.loading")}
          </p>
        </Show>
        <Show when={props.loaded && !props.error && sections().length === 0}>
          <div class="group-threads__empty" data-reading-empty>
            <p>{filter() === "all" ? t("group.threads.empty") : t("group.directory.empty")}</p>
            <Show when={filter() !== "all"}>
              <Button variant="quiet" size="sm" onClick={clearFilter}>
                {t("task.filter.clear")}
              </Button>
            </Show>
          </div>
        </Show>
        <For each={sections().map((section) => section.key)}>
          {(key, index) => {
            const section = () => sections().find((known) => known.key === key);
            const headingId = () => `group-reading-${instanceId}-${key}-heading`;
            const listId = () => `${headingId()}-list`;
            const isFolded = () => index() > 0 && folded()[key] === true;
            const count = () => section()?.items.length ?? 0;
            const heading = () =>
              t("group.reading.heading", {
                label: t(SECTION_LABEL[key]),
                count: count(),
              });
            const foldLabel = () =>
              t(isFolded() ? "group.reading.expand" : "group.reading.collapse");
            onCleanup(() => sectionEls.delete(key));
            return (
              <section
                class="group-reading__section"
                data-group={key}
                aria-labelledby={headingId()}
                ref={(element) => {
                  sectionEls.set(key, element);
                }}
              >
                <Show
                  when={index() > 0}
                  fallback={
                    <h2 id={headingId()} class="sr-only">
                      {heading()}
                    </h2>
                  }
                >
                  <h2
                    id={headingId()}
                    class="group-reading__heading"
                    data-group={key}
                    aria-label={heading()}
                  >
                    <button
                      type="button"
                      class="group-reading__heading-button"
                      aria-label={`${heading()} ${foldLabel()}`}
                      aria-expanded={!isFolded() ? "true" : "false"}
                      aria-controls={isFolded() ? undefined : listId()}
                      onClick={() => toggleFold(key)}
                    >
                      <SectionSymbol section={key} />
                      <span class="group-reading__label">{t(SECTION_LABEL[key])}</span>
                      <span class="group-reading__count">{count()}</span>
                      <span class="group-reading__fold">{foldLabel()}</span>
                      <Icon
                        name={isFolded() ? "chevron-down" : "chevron-up"}
                        size="sm"
                        class="group-reading__chev"
                      />
                    </button>
                  </h2>
                </Show>
                <Show when={!isFolded()}>
                  <ul class="group-threads__list" id={listId()}>
                    <For each={section()?.items ?? []}>
                      {(summary) => <Row summary={summary} sectionKey={key} />}
                    </For>
                  </ul>
                </Show>
              </section>
            );
          }}
        </For>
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
            <For each={filters}>
              {(kind) => (
                <button
                  type="button"
                  class="group-reading__option"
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
                  <span class="group-reading__count">{countFor(kind)}</span>
                </button>
              )}
            </For>
            <Show when={unreadCount() > 0 && props.onMarkAllRead}>
              <button
                type="button"
                class="group-reading__option"
                onClick={() => {
                  props.onMarkAllRead?.();
                  setFilterOpen(false);
                }}
              >
                <span class="group-reading__option-mark" aria-hidden="true">
                  <Icon name="check" size="sm" />
                </span>
                <span class="group-reading__option-label">{t("group.threads.markAllRead")}</span>
              </button>
            </Show>
          </div>
        </DialogShell>
      </Show>
      <Show when={jumpOpen() && sections().length > 1}>
        <MenuPanel
          anchor={jumpAnchor()}
          open={jumpOpen()}
          sheet={groupPhone()}
          onClose={() => setJumpOpen(false)}
          align="start"
          minWidth={200}
          maxWidth={280}
          label={t("group.reading.jump")}
        >
          <For each={sections()}>
            {(section) => (
              <MenuItem
                start={<SectionSymbol section={section.key} />}
                label={t(SECTION_LABEL[section.key])}
                count={section.items.length}
                ariaCurrent={currentSection()?.key === section.key ? "page" : undefined}
                iconEnd={currentSection()?.key === section.key ? "check" : undefined}
                data-section-jump={section.key}
                onSelect={() => jumpTo(section.key)}
              />
            )}
          </For>
        </MenuPanel>
      </Show>
    </section>
  );
}
