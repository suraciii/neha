import { For, Show } from "solid-js";
import type { Author, Bot, Group, ThreadSummary, User } from "@/shared/api";
import { t } from "@/shared/i18n";
import { plainPreview } from "@/shared/lib/format";

interface GroupThreadsProps {
  group: Group;
  users: User[];
  bots: Bot[];
  threads: ThreadSummary[];
  loading: boolean;
  error: string | null;
  onRetry: () => void;
  onOpen: (thread: string) => void;
}

// The Group's first-class Threads view. The Space owns the order and the latest
// reply projection; this view only presents those rows and opens one Thread.
export default function GroupThreads(props: GroupThreadsProps) {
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

  return (
    <section
      class="group-threads"
      aria-label={t("group.threads.title", { name: props.group.name })}
    >
      <div class="group-threads__body">
        <Show when={props.error}>
          {(said) => (
            <div class="group-threads__empty">
              <p role="alert">{said()}</p>
              <button class="btn btn--quiet" type="button" onClick={props.onRetry}>
                {t("group.threads.retry")}
              </button>
            </div>
          )}
        </Show>
        <Show when={!props.error && props.loading}>
          <p class="group-threads__empty" role="status">
            {t("common.loading")}
          </p>
        </Show>
        <Show when={!props.error && !props.loading && props.threads.length === 0}>
          <p class="group-threads__empty">{t("group.threads.empty")}</p>
        </Show>
        <Show when={!props.loading && props.threads.length > 0}>
          <ul class="group-threads__list">
            <For each={props.threads}>
              {(summary) => (
                <li>
                  <button
                    class="group-threads__row"
                    type="button"
                    aria-label={t("group.threads.openRow", {
                      preview: plainPreview(summary.thread.preview),
                    })}
                    onClick={() => props.onOpen(summary.thread.id)}
                  >
                    <span class="group-threads__preview">
                      {plainPreview(summary.thread.preview)}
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
                      <span>{replyLabel(summary.thread.reply_count)}</span>
                      <span>{statusLabel(summary.status)}</span>
                      <span>{participantsLabel(summary.thread.participants.length)}</span>
                    </span>
                  </button>
                </li>
              )}
            </For>
          </ul>
        </Show>
      </div>
    </section>
  );
}
