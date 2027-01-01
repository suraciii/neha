import { Show } from "solid-js";
import { BotAvatar } from "@/entities/bot";
import type {
  BotPicture,
  Message,
  TaskView,
  ThreadSummary,
  UnreadThreadSummary,
} from "@/shared/api";
import { locale, t } from "@/shared/i18n";
import { WAITING_KIND_KEYS } from "@/shared/lib/domain";
import { localizedFailureCopy } from "@/shared/lib/errors";
import { plainPreview, timeOfDay } from "@/shared/lib/format";
import Avatar from "@/shared/ui/Avatar";
import Icon from "@/shared/ui/Icon";
import type { ThreadWaiting } from "../../model/threadWaiting";
import { threadHasLiveWork } from "../../model/threadWork";

export type GroupAvatar =
  { kind: "bot"; name: string; picture?: BotPicture | null } | { kind: "user"; name: string };

export function GroupAvatarFace(avatarProps: { avatar: GroupAvatar }) {
  return (
    <Show
      when={avatarProps.avatar.kind === "bot" ? avatarProps.avatar : null}
      fallback={<Avatar name={avatarProps.avatar.name} />}
    >
      {(bot) => <BotAvatar name={bot().name} picture={bot().picture} size="md" />}
    </Show>
  );
}

export interface GroupThreadRootBarProps {
  message: Message;
  summary: ThreadSummary | undefined;
  unread: UnreadThreadSummary | undefined;
  draft: boolean;
  waiting: ThreadWaiting | undefined;
  liveCoding: { running: number; bot: string | null } | null;
  waitingThreadIds?: ReadonlySet<string>;
  rootTask: TaskView | undefined;
  phone: boolean;
  connectionUncertain?: boolean;
  groupAvatar: (
    author: { kind: "user" | "bot"; id: string } | null | undefined,
  ) => GroupAvatar | null;
  replyLabel: (count: number) => string;
  onOpen: () => void;
}

// The Group stream's Thread root row: the reply count, latest author, unread
// and live work marks, and the way into the Thread. The phone composition and
// the desktop reading layout differ only in which marks they show and where;
// one row renders both instead of carrying two copies of the same markup.
export function GroupThreadRootBar(props: GroupThreadRootBarProps) {
  const summary = () => props.summary;
  const unread = () => props.unread;
  const replyCount = () => summary()?.thread.reply_count ?? 0;
  // A settled topic draws its row once it has replies, a draft, or unread
  // replies. A running or waiting topic draws one while live even if the
  // summary has not landed yet.
  const showReplies = () =>
    summary() !== undefined && (replyCount() > 0 || props.draft || unread() !== undefined);
  const uncertain = () => props.connectionUncertain === true;
  const waiting = () => (uncertain() ? undefined : props.waiting);
  const liveCoding = () => (uncertain() ? null : props.liveCoding);
  const runningCoding = () => liveCoding()?.running ?? 0;
  const isWaiting = () =>
    !uncertain() &&
    (waiting() !== undefined || props.waitingThreadIds?.has(props.message.id) === true);
  const isRunning = () => {
    if (uncertain() || isWaiting()) return false;
    if (runningCoding() > 0) return true;
    const current = summary();
    return current !== undefined && threadHasLiveWork(current, runningCoding());
  };
  const isFailed = () =>
    !isWaiting() &&
    !isRunning() &&
    (summary()?.status === "failed" || props.rootTask?.state === "failed");
  const state = (): "settled" | "running" | "waiting" | "failed" =>
    isWaiting() ? "waiting" : isRunning() ? "running" : isFailed() ? "failed" : "settled";
  const showRow = () => showReplies() || isWaiting() || isRunning() || isFailed();
  const localizedPreview = (raw: string) => {
    const copy = localizedFailureCopy(raw, undefined, locale());
    return copy === null ? raw : t(copy.key, copy.params);
  };
  const waitingPrompt = () => {
    if (!isWaiting()) return null;
    const entry = waiting();
    return (
      (
        localizedPreview(entry?.prompt ?? "") ||
        plainPreview(localizedPreview(summary()?.thread.latest?.preview ?? ""))
      ).trim() || (entry ? t(WAITING_KIND_KEYS[entry.kind]) : t("group.directory.waiting"))
    );
  };
  const rowCountLabel = () => {
    if (replyCount() === 0 && !props.draft && state() === "running") {
      return t("chat.working");
    }
    if (!summary() && state() === "waiting") {
      const kind = waiting()?.kind;
      return kind ? t(WAITING_KIND_KEYS[kind]) : t("group.directory.waiting");
    }
    if (replyCount() === 0 && !props.draft && state() === "failed") {
      return t("chat.failed");
    }
    return props.replyLabel(replyCount());
  };
  const rowAvatar = (): GroupAvatar | null => {
    if (state() === "waiting") {
      const bot = waiting()?.bot;
      if (bot) {
        const avatar = props.groupAvatar({ kind: "bot", id: bot });
        if (avatar) return avatar;
      }
    }
    if (state() === "running") {
      const bot = liveCoding()?.bot;
      if (bot) {
        const avatar = props.groupAvatar({ kind: "bot", id: bot });
        if (avatar) return avatar;
      }
    }
    return props.groupAvatar(summary()?.thread.latest?.author ?? props.message.author);
  };
  const rowTime = () => {
    const current = summary();
    if (!current) return "";
    return timeOfDay(current.thread.latest?.at ?? current.thread.last_activity);
  };
  const preview = () =>
    plainPreview(localizedPreview(summary()?.thread.preview ?? props.message.text));
  const rowLabel = () => {
    const openRow = t("group.threads.openRow", { preview: preview() });
    const prompt = waitingPrompt();
    if (prompt !== null) {
      return [unread() ? t("group.threads.newReplies") : "", prompt, openRow]
        .filter((part) => part !== "")
        .join(" · ");
    }
    const parts: string[] = [];
    if (unread()) parts.push(t("group.threads.newReplies"));
    if (state() === "failed") parts.push(t("chat.failed"));
    const count = rowCountLabel();
    if (!parts.includes(count)) parts.push(count);
    if (state() === "running") {
      if (count !== t("chat.working")) parts.push(t("chat.working"));
      if (runningCoding() > 0) {
        parts.push(t("chat.coding.count", { count: runningCoding() }));
      }
    }
    parts.push(openRow);
    return parts.join(" · ");
  };
  // A zero-reply working or failed topic already carries its state word; do
  // not print it a second time beside the state mark.
  const rowCountLabelVisible = () => {
    const label = rowCountLabel();
    if (state() === "failed" && label === t("chat.failed")) return false;
    if (state() === "running" && label === t("chat.working")) return false;
    return true;
  };

  return (
    <>
      <Show when={showRow()}>
        <div class="msg-links msg-links--root">
          <button
            class={`group-thread-root${unread() ? " is-unread" : ""}`}
            data-thread-state={state()}
            data-thread-unread={unread() ? "true" : undefined}
            type="button"
            aria-label={rowLabel()}
            onClick={() => props.onOpen()}
          >
            <Show
              when={state() === "waiting"}
              fallback={
                <>
                  <span class="group-thread-root__reply">
                    {/* Desktop puts its state dots before the avatar; the phone
                        puts the unread dot after it and its failed dot just
                        before the failure word. Keep that DOM order: the CSS
                        does not reorder these marks. */}
                    <Show when={!props.phone && state() === "failed"}>
                      <span
                        class="group-thread-root__dot group-thread-root__dot--failed"
                        aria-hidden="true"
                      />
                    </Show>
                    <Show when={!props.phone && unread() && state() !== "failed"}>
                      <span
                        class="group-thread-root__dot group-thread-root__dot--unread"
                        aria-hidden="true"
                      />
                    </Show>
                    <Show when={rowAvatar()}>
                      {(avatar) => (
                        <span class="group-thread-root__avatar" aria-hidden="true">
                          <GroupAvatarFace avatar={avatar()} />
                        </span>
                      )}
                    </Show>
                    <Show when={props.phone && unread()}>
                      <span class="group-thread-root__dot" aria-hidden="true" />
                    </Show>
                    <Show when={props.phone && state() === "failed"}>
                      <span
                        class="group-thread-root__dot group-thread-root__dot--failed"
                        aria-hidden="true"
                      />
                    </Show>
                    <Show when={state() === "failed"}>
                      <span class="group-thread-root__failed">{t("chat.failed")}</span>
                    </Show>
                    <Show when={props.phone || rowCountLabelVisible()}>
                      <span class="group-thread-root__count">{rowCountLabel()}</span>
                    </Show>
                    <Show when={props.phone ? summary() : summary() && state() !== "running"}>
                      <span class="group-thread-root__time">· {rowTime()}</span>
                    </Show>
                  </span>
                  <Show when={state() === "running"}>
                    <span class="group-thread-root__live">
                      <span class="thread-pulse" aria-hidden="true" />
                      <Show when={!props.phone}>
                        <span class="group-thread-root__work">{t("chat.working")}</span>
                      </Show>
                      <Show when={runningCoding() > 0}>
                        <Show
                          when={props.phone}
                          fallback={
                            <span class="group-thread-root__qty">
                              <Icon name="coding" size="sm" />
                              <span>×{runningCoding()}</span>
                            </span>
                          }
                        >
                          <Icon name="coding" size="sm" />
                          <span>×{runningCoding()}</span>
                        </Show>
                      </Show>
                    </span>
                  </Show>
                  <Icon name="chevron-right" size="sm" class="group-thread-root__chev" />
                </>
              }
            >
              <span class="group-thread-root__reply">
                <Show when={!props.phone}>
                  <span
                    class="group-thread-root__dot group-thread-root__dot--waiting"
                    aria-hidden="true"
                  />
                </Show>
                <Show when={rowAvatar()}>
                  {(avatar) => (
                    <span class="group-thread-root__avatar" aria-hidden="true">
                      <GroupAvatarFace avatar={avatar()} />
                    </span>
                  )}
                </Show>
                <span class="group-thread-root__prompt">{waitingPrompt()}</span>
              </span>
              <Icon name="arrow-right" size="sm" class="group-thread-root__arrow" />
            </Show>
          </button>
        </div>
      </Show>
      <Show when={props.phone && !showRow()}>
        <div class="group-fresh-time">
          <time datetime={props.message.at}>{timeOfDay(props.message.at)}</time>
        </div>
      </Show>
    </>
  );
}
