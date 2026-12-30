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
import { locale, type MessageKey, t } from "@/shared/i18n";
import { WAITING_KIND_KEYS } from "@/shared/lib/domain";
import { dayLabel, isToday, plainPreview, timeOfDay } from "@/shared/lib/format";
import Avatar from "@/shared/ui/Avatar";
import Badge from "@/shared/ui/Badge";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import FilterChip from "@/shared/ui/FilterChip";
import Icon from "@/shared/ui/Icon";
import type { ThreadWaiting } from "../model/threadWaiting";

type DirectoryFilter = "all" | "waiting" | "mine" | "draft";

type RowAvatar =
  { kind: "bot"; name: string; picture?: BotPicture | null } | { kind: "user"; name: string };

function RowAvatarFace(props: { avatar: RowAvatar }) {
  return (
    <Show
      when={props.avatar.kind === "bot" ? props.avatar : null}
      fallback={<Avatar name={props.avatar.name} />}
    >
      {(bot) => <BotAvatar name={bot().name} picture={bot().picture} size="md" />}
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
}

// The Group's first-class Threads workbench. The Space owns the base order
// (last_activity_seq DESC); this view adds attention priority above it while
// keeping the backend order inside each priority band, and opens one Thread.
export default function GroupThreads(props: GroupThreadsProps) {
  const [filter, setFilter] = createSignal<DirectoryFilter>("all");
  createEffect(
    () => props.group.id,
    (id, previous) => {
      if (previous !== undefined && id !== previous) setFilter("all");
    },
  );
  const statusLabel = (status: ThreadSummary["status"]) => {
    if (status === "working") return t("chat.working");
    if (status === "failed") return t("chat.failed");
    return t("group.threads.status.idle");
  };
  const replyLabel = (count: number) =>
    t(count === 1 ? "group.threads.reply.one" : "group.threads.reply.other", { count });
  const participantsLabel = (count: number) =>
    t(count === 1 ? "group.threads.participant.one" : "group.threads.participant.other", {
      count,
    });
  const authorName = (author: Author) =>
    author.kind === "bot"
      ? (props.bots.find((bot) => bot.id === author.id)?.name ?? t("group.member"))
      : (props.users.find((user) => user.id === author.id)?.display_name ?? t("group.member"));

  const boundTaskByThread = createMemo(() => {
    const map = new Map<string, TaskView>();
    for (const task of props.tasks ?? []) {
      if (task.state === "canceled") continue;
      map.set(task.thread, task);
      map.set(task.root_message, task);
    }
    return map;
  });

  const waitingEntry = (threadId: string) => props.waitingByThread?.get(threadId);
  const isWaiting = (summary: ThreadSummary) => waitingEntry(summary.thread.id) !== undefined;
  const isUnread = (threadId: string) => Boolean(props.unreadThreads?.[threadId]);
  const runningCoding = (threadId: string) => props.codingThread?.(threadId)?.running ?? 0;
  const boundTask = (threadId: string) => boundTaskByThread().get(threadId) ?? null;
  const isFailed = (summary: ThreadSummary) =>
    summary.status === "failed" || boundTask(summary.thread.id)?.state === "failed";
  const unreadCount = createMemo(() => Object.keys(props.unreadThreads ?? {}).length);

  // Attention priority: waiting, unread, active/failed, then the server's
  // last-activity order. Array#sort is stable, so each band keeps that order.
  const priority = (summary: ThreadSummary) => {
    const id = summary.thread.id;
    if (isWaiting(summary)) return 0;
    if (isUnread(id)) return 1;
    if (
      summary.status === "working" ||
      summary.status === "failed" ||
      runningCoding(id) > 0 ||
      boundTask(id)?.state === "failed"
    ) {
      return 2;
    }
    return 3;
  };
  const matching = createMemo(() => {
    const active = filter();
    const filtered = props.threads.filter((summary) => {
      if (active === "waiting") return isWaiting(summary);
      if (active === "mine") {
        return summary.thread.participants.some(
          (participant) => participant.id === props.accountId,
        );
      }
      if (active === "draft") {
        return (props.drafts?.[summary.thread.id] ?? "").trim() !== "";
      }
      return true;
    });
    return filtered
      .map((summary, index) => ({ summary, index, rank: priority(summary) }))
      .sort((left, right) => left.rank - right.rank || left.index - right.index)
      .map((entry) => entry.summary);
  });
  const filters: DirectoryFilter[] = ["all", "waiting", "mine", "draft"];
  const filterLabel = (kind: DirectoryFilter) => t(`group.directory.${kind}`);
  const countFor = (kind: DirectoryFilter) => {
    if (kind === "all") return props.threads.length;
    if (kind === "waiting") return props.threads.filter(isWaiting).length;
    if (kind === "mine") {
      return props.threads.filter((summary) =>
        summary.thread.participants.some((participant) => participant.id === props.accountId),
      ).length;
    }
    return props.threads.filter(
      (summary) => (props.drafts?.[summary.thread.id] ?? "").trim() !== "",
    ).length;
  };

  const rowTime = (summary: ThreadSummary) => {
    const value = summary.thread.latest?.at ?? summary.thread.last_activity;
    const date = new Date(value);
    if (Number.isNaN(date.getTime())) return "";
    return isToday(date) ? timeOfDay(value) : dayLabel(value, locale());
  };
  const rowTitle = (summary: ThreadSummary) =>
    boundTask(summary.thread.id)?.title?.trim() || plainPreview(summary.thread.preview);
  const waitingText = (summary: ThreadSummary) => {
    const entry = waitingEntry(summary.thread.id);
    const prompt = entry?.prompt?.trim();
    if (prompt) return prompt;
    const preview = plainPreview(summary.thread.latest?.preview ?? "").trim();
    return preview || (entry ? t(WAITING_KIND_KEYS[entry.kind]) : t("group.directory.waiting"));
  };
  const rowAvatar = (summary: ThreadSummary): RowAvatar | null => {
    const id = summary.thread.id;
    const waitingBot = isWaiting(summary) ? waitingEntry(id)?.bot : null;
    const coding = props.codingThread?.(id) ?? null;
    const codingBot = (coding?.running ?? 0) > 0 ? coding?.bot : null;
    const author: Author | null =
      waitingBot != null
        ? { kind: "bot", id: waitingBot }
        : codingBot != null
          ? { kind: "bot", id: codingBot }
          : (summary.thread.latest?.author ?? summary.thread.author);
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

  return (
    <section
      class="group-threads"
      aria-label={t("group.threads.title", { name: props.group.name })}
    >
      <Show when={!props.error && props.loaded}>
        <div class="group-threads__filters">
          <For each={filters}>
            {(kind) => (
              <FilterChip
                active={filter() === kind}
                count={countFor(kind)}
                onClick={() => setFilter(kind)}
              >
                {filterLabel(kind)}
              </FilterChip>
            )}
          </For>
          <Show when={unreadCount() > 0 && props.onMarkAllRead}>
            <Button
              variant="quiet"
              size="sm"
              class="group-threads__mark-all"
              onClick={() => props.onMarkAllRead?.()}
            >
              {t("group.threads.markAllRead")}
            </Button>
          </Show>
        </div>
      </Show>
      <div class="group-threads__body">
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
        <Show when={props.loaded && !props.error && matching().length === 0}>
          <p class="group-threads__empty">
            {filter() === "all" ? t("group.threads.empty") : t("group.directory.empty")}
          </p>
        </Show>
        <Show when={matching().length > 0}>
          <ul class="group-threads__list">
            <For each={matching()}>
              {(summary) => {
                const id = () => summary.thread.id;
                const bound = () => boundTask(id());
                const unread = () => isUnread(id());
                const waiting = () => isWaiting(summary);
                const selected = () => props.activeThreadId === id();
                const avatar = () => rowAvatar(summary);
                const latest = () => summary.thread.latest;
                const title = () => rowTitle(summary);
                return (
                  <li>
                    <button
                      class={`group-threads__row${unread() ? " is-unread" : ""}${waiting() ? " is-waiting" : ""}${selected() ? " is-selected" : ""}`}
                      type="button"
                      data-thread-unread={unread() ? "true" : undefined}
                      data-thread-status={summary.status}
                      aria-current={selected() ? "true" : undefined}
                      aria-label={t("group.threads.openRow", { preview: title() })}
                      onClick={() => props.onOpen(id())}
                    >
                      <span class="group-threads__avatar" aria-hidden="true">
                        <Show when={avatar()} fallback={<Avatar name={t("group.member")} />}>
                          {(face) => <RowAvatarFace avatar={face()} />}
                        </Show>
                      </span>
                      <span class="group-threads__row-body">
                        <span class="group-threads__title-row">
                          <Show when={waiting() || unread()}>
                            <span
                              class={`group-threads__dot${waiting() ? " group-threads__dot--waiting" : ""}`}
                              aria-hidden="true"
                            />
                          </Show>
                          <span class="group-threads__preview">{title()}</span>
                          <Show when={bound()}>
                            {(task) => (
                              <Badge
                                tone={
                                  task().state === "failed" || task().state === "blocked"
                                    ? "danger"
                                    : task().state === "completed"
                                      ? "success"
                                      : undefined
                                }
                                class="group-threads__task-badge"
                              >
                                {t(`task.state.${task().state}` as MessageKey)}
                              </Badge>
                            )}
                          </Show>
                          <span class="group-threads__time">{rowTime(summary)}</span>
                        </span>
                        <Show when={waiting()}>
                          <span class="group-threads__latest group-threads__waiting">
                            {waitingText(summary)}
                          </span>
                        </Show>
                        <Show when={!waiting() && latest()}>
                          {(reply) => (
                            <span class="group-threads__latest">
                              <span class="group-threads__latest-author">
                                {authorName(reply().author)}
                              </span>
                              <span class="group-threads__latest-text">
                                {plainPreview(reply().preview)}
                              </span>
                            </span>
                          )}
                        </Show>
                        <span class="group-threads__meta">
                          <Show when={unread()}>
                            <span class="group-threads__new">{t("group.threads.newReplies")}</span>
                          </Show>
                          <span>{replyLabel(summary.thread.reply_count)}</span>
                          <span>{participantsLabel(summary.thread.participants.length)}</span>
                          <Show when={summary.status === "working" || isFailed(summary)}>
                            <span class="group-threads__status">
                              {statusLabel(isFailed(summary) ? "failed" : summary.status)}
                            </span>
                          </Show>
                          <Show when={runningCoding(id()) > 0}>
                            <span class="group-threads__coding">
                              <span class="thread-pulse" aria-hidden="true" />
                              <Icon name="coding" size="sm" />
                              <span>×{runningCoding(id())}</span>
                            </span>
                          </Show>
                        </span>
                      </span>
                    </button>
                  </li>
                );
              }}
            </For>
          </ul>
        </Show>
      </div>
    </section>
  );
}
