import { createMemo, createSignal, For, Show } from "solid-js";
import type {
  Author,
  Bot,
  Group,
  TaskView,
  ThreadSummary,
  UnreadThreadSummary,
  User,
} from "@/shared/api";
import { type MessageKey, t } from "@/shared/i18n";
import { plainPreview } from "@/shared/lib/format";
import Badge from "@/shared/ui/Badge";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import FilterChip from "@/shared/ui/FilterChip";
import IconButton from "@/shared/ui/IconButton";

type DirectoryFilter = "all" | "mine" | "waiting" | "draft";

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
  onBack?: () => void;
  accountId?: string;
  // Draft text by Thread id, from the page's per-Thread composer drafts.
  drafts?: Record<string, string>;
  // Relevant unread Threads inside this Group, keyed by Thread root id.
  unreadThreads?: Record<string, UnreadThreadSummary>;
  // Marks every unread Thread in this Group read.
  onMarkAllRead?: () => void;
}

// The Group's first-class Threads view. The Space owns the order and the latest
// reply projection; this view only presents those rows and opens one Thread.
export default function GroupThreads(props: GroupThreadsProps) {
  const [filter, setFilter] = createSignal<DirectoryFilter>("all");
  const statusLabel = (status: ThreadSummary["status"]) => {
    if (status === "working") return t("chat.working");
    if (status === "waiting") return t("chat.waiting.short");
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

  const isUnread = (threadId: string) => Boolean(props.unreadThreads?.[threadId]);
  const unreadCount = createMemo(() => Object.keys(props.unreadThreads ?? {}).length);
  const matching = createMemo(() => {
    const active = filter();
    const filtered =
      active === "all"
        ? props.threads
        : active === "mine"
          ? props.threads.filter((summary) =>
              summary.thread.participants.some((participant) => participant.id === props.accountId),
            )
          : active === "waiting"
            ? props.threads.filter((summary) => summary.status === "waiting")
            : props.threads.filter(
                (summary) => (props.drafts?.[summary.thread.id] ?? "").trim() !== "",
              );
    if (unreadCount() === 0) return filtered;
    const unreadRows: ThreadSummary[] = [];
    const readRows: ThreadSummary[] = [];
    for (const summary of filtered) {
      if (isUnread(summary.thread.id)) unreadRows.push(summary);
      else readRows.push(summary);
    }
    return [...unreadRows, ...readRows];
  });
  const filters: DirectoryFilter[] = ["all", "mine", "waiting", "draft"];
  const filterLabel = (kind: DirectoryFilter) => t(`group.directory.${kind}`);
  const countFor = (kind: DirectoryFilter) => {
    if (kind === "all") return props.threads.length;
    if (kind === "mine")
      return props.threads.filter((summary) =>
        summary.thread.participants.some((participant) => participant.id === props.accountId),
      ).length;
    if (kind === "waiting")
      return props.threads.filter((summary) => summary.status === "waiting").length;
    return props.threads.filter(
      (summary) => (props.drafts?.[summary.thread.id] ?? "").trim() !== "",
    ).length;
  };

  return (
    <section
      class="group-threads"
      aria-label={t("group.threads.title", { name: props.group.name })}
    >
      <header class="group-threads__head">
        <Show when={props.onBack}>
          <IconButton
            icon="chevron-left"
            label={t("group.directory.back")}
            class="group-threads__back"
            onClick={() => props.onBack?.()}
          />
        </Show>
        <h2>{t("group.directory.title")}</h2>
        <span class="group-threads__count">{props.group.name}</span>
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
      </header>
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
                const bound = () => boundTaskByThread().get(summary.thread.id) ?? null;
                const rowLabel = () =>
                  bound()?.title?.trim() || plainPreview(summary.thread.preview);
                const unread = () => isUnread(summary.thread.id);
                const waiting = () => summary.status === "waiting";
                return (
                  <li>
                    <button
                      class={`group-threads__row${unread() ? " is-unread" : ""}`}
                      type="button"
                      data-thread-unread={unread() ? "true" : undefined}
                      aria-label={t("group.threads.openRow", {
                        preview: rowLabel(),
                      })}
                      onClick={() => props.onOpen(summary.thread.id)}
                    >
                      <span class="group-threads__title-row">
                        <Show when={waiting() || unread()}>
                          <span
                            class={`group-threads__dot${waiting() ? " group-threads__dot--waiting" : ""}`}
                            aria-hidden="true"
                          />
                        </Show>
                        <span class="group-threads__preview">{rowLabel()}</span>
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
                      </span>
                      <Show when={summary.thread.latest}>
                        {(latest) => (
                          <span class="group-threads__latest">
                            <span class="group-threads__latest-author">
                              {authorName(latest().author)}
                            </span>
                            <span>{plainPreview(latest().preview)}</span>
                          </span>
                        )}
                      </Show>
                      <span class="group-threads__meta">
                        <Show when={unread()}>
                          <span class="group-threads__new">{t("group.threads.newReplies")}</span>
                        </Show>
                        <span>{replyLabel(summary.thread.reply_count)}</span>
                        <span>{statusLabel(summary.status)}</span>
                        <span>{participantsLabel(summary.thread.participants.length)}</span>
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
