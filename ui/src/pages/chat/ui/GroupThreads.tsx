import { createEffect, createSignal, For, onCleanup, onSettled, Show } from "solid-js";
import type { Account, Bot, Commands, Group, Message, ThreadSummary, User } from "@/shared/api";
import { t } from "@/shared/i18n";
import { messageFor } from "@/shared/lib/errors";
import { holdFocusIn } from "@/shared/lib/focusTrap";
import { openShortcutLayer } from "@/shared/lib/shortcuts";
import Icon from "@/shared/ui/Icon";

interface GroupThreadsProps {
  account: Account;
  users: User[];
  bots: Bot[];
  group: Group;
  commands: Commands;
  // Starts a root Message when `thread` is null, or replies in that Thread.
  onSend: (text: string, thread: string | null) => Promise<"failed" | "unknown" | null>;
  onClose: () => void;
}

// The Group's Threads, read from the Space when the sheet opens. A Thread opens
// in place: its root preview and every reply are read through the Thread filter
// of `conversation_read`, so the Group stream stays a list of Thread roots.
export default function GroupThreads(props: GroupThreadsProps) {
  const [threads, setThreads] = createSignal<ThreadSummary[]>([]);
  const [loading, setLoading] = createSignal(true);
  const [error, setError] = createSignal<string | null>(null);
  const [selected, setSelected] = createSignal<ThreadSummary | null>(null);
  const [messages, setMessages] = createSignal<Message[]>([]);
  const [threadLoading, setThreadLoading] = createSignal(false);
  const [text, setText] = createSignal("");
  const [sending, setSending] = createSignal(false);
  const [failed, setFailed] = createSignal<"threads" | "thread" | null>(null);
  let generation = 0;
  let threadGeneration = 0;
  let panel: HTMLDivElement | undefined;
  let close: HTMLButtonElement | undefined;
  let back: HTMLButtonElement | undefined;
  let composer: HTMLTextAreaElement | undefined;
  const restore = document.activeElement instanceof HTMLElement ? document.activeElement : null;

  createEffect(
    () => props.group.id,
    (group) => void load(group),
  );
  onCleanup(() => {
    generation += 1;
  });

  async function load(group: string) {
    const current = ++generation;
    setLoading(true);
    setFailed(null);
    setError(null);
    try {
      const answer = await props.commands.command<ThreadSummary[]>("group_threads_list", { group });
      if (current !== generation) return;
      setThreads(answer);
      setLoading(false);
    } catch (reason) {
      if (current !== generation) return;
      setFailed("threads");
      setError(messageFor(reason));
      setLoading(false);
    }
  }

  async function open(summary: ThreadSummary) {
    const current = ++threadGeneration;
    setSelected(summary);
    setThreadLoading(true);
    setFailed(null);
    setError(null);
    try {
      const answer = await props.commands.command<Message[]>("conversation_read", {
        conversation: props.group.id,
        thread: summary.thread.id,
      });
      if (current !== threadGeneration) return;
      setMessages(answer);
    } catch (reason) {
      if (current !== threadGeneration) return;
      setFailed("thread");
      setError(messageFor(reason));
    } finally {
      if (current === threadGeneration) {
        setThreadLoading(false);
        back?.focus();
      }
    }
  }

  function closeThread() {
    threadGeneration += 1;
    setSelected(null);
    setMessages([]);
    setText("");
    composer?.blur();
  }

  async function send() {
    const body = text().trim();
    if (body === "" || sending()) return;
    setSending(true);
    setError(null);
    const refused = await props.onSend(body, selected()?.thread.id ?? null);
    setSending(false);
    if (refused === "failed") {
      setError(t("group.threads.sendFailed"));
      return;
    }
    // An unknown acknowledgement may already have delivered the Message:
    // clearing the text is the only safe retry to offer.
    setText("");
    if (refused === "unknown") {
      setError(t("group.threads.sendUnknown"));
      return;
    }
    if (selected()) {
      await open(selected()!);
      await load(props.group.id);
    } else {
      props.onClose();
    }
  }

  onSettled(() => {
    close?.focus();
    const remove = openShortcutLayer({ id: "group-threads", close: props.onClose });
    return () => remove();
  });
  const releaseFocus = holdFocusIn({ panel: () => panel, fallback: () => close });
  onCleanup(() => {
    releaseFocus();
    if (restore?.isConnected) restore.focus();
  });

  const canPost = () => {
    if (props.group.owner === props.account.id) return true;
    const member = props.group.members.find(
      (known) => known.member.kind === "user" && known.member.id === props.account.id,
    );
    if (member?.role === "post" || member?.role === "manage") return true;
    return props.group.everyone === "post";
  };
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
  const authorName = (message: Message) => {
    if (message.author.kind === "bot") {
      return props.bots.find((bot) => bot.id === message.author.id)?.name ?? t("group.member");
    }
    return (
      props.users.find((user) => user.id === message.author.id)?.display_name ?? t("group.member")
    );
  };

  return (
    <div class="dialog-layer">
      <div
        class="dialog group-sheet group-threads"
        ref={panel}
        role="dialog"
        aria-modal="true"
        aria-label={t("group.threads.title", { name: props.group.name })}
      >
        <header class="dialog__head">
          <Show when={selected()}>
            <button class="btn btn--quiet" type="button" ref={back} onClick={closeThread}>
              {t("group.threads.back")}
            </button>
          </Show>
          <h2 class="dialog__title">
            {selected()
              ? selected()!.thread.preview
              : t("group.threads.title", { name: props.group.name })}
          </h2>
          <button
            class="dialog__close"
            type="button"
            ref={close}
            aria-label={t("group.threads.close")}
            onClick={props.onClose}
          >
            <Icon name="x" size="sm" />
          </button>
        </header>
        <div class="group-sheet__form group-threads__body">
          <Show when={error()}>
            {(said) => (
              <div class="group-threads__empty">
                <p role="alert">{said()}</p>
                <button
                  class="btn btn--quiet"
                  type="button"
                  onClick={() =>
                    failed() === "thread" && selected()
                      ? void open(selected()!)
                      : void load(props.group.id)
                  }
                >
                  {t("group.threads.retry")}
                </button>
              </div>
            )}
          </Show>
          <Show when={selected()}>
            {(summary) => (
              <>
                <p class="group-threads__root">{summary().thread.preview}</p>
                <Show when={threadLoading()}>
                  <p class="group-threads__empty" role="status">
                    {t("common.loading")}
                  </p>
                </Show>
                <Show when={!threadLoading() && messages().length === 0}>
                  <p class="group-threads__empty">{t("group.threads.noReplies")}</p>
                </Show>
                <ul class="group-threads__messages">
                  <For each={messages()}>
                    {(message) => (
                      <li class="group-threads__message">
                        <span class="group-threads__author">{authorName(message)}</span>
                        <span>{message.text}</span>
                        <Show when={message.file}>
                          <span class="group-threads__meta">{t("group.threads.file")}</span>
                        </Show>
                        <Show when={message.card}>
                          <span class="group-threads__meta">{t("group.threads.card")}</span>
                        </Show>
                      </li>
                    )}
                  </For>
                </ul>
                <Show when={canPost()}>
                  <div class="group-threads__composer">
                    <textarea
                      class="input"
                      ref={composer}
                      rows={2}
                      value={text()}
                      placeholder={t("group.threads.reply")}
                      onInput={(event) => setText(event.currentTarget.value)}
                    />
                    <button
                      class="btn btn--primary"
                      type="button"
                      disabled={sending() || text().trim() === ""}
                      onClick={() => void send()}
                    >
                      {sending() ? t("group.threads.sending") : t("group.threads.replyAction")}
                    </button>
                  </div>
                </Show>
              </>
            )}
          </Show>
          <Show when={!selected() && !error() && loading()}>
            <p class="group-threads__empty" role="status">
              {t("common.loading")}
            </p>
          </Show>
          <Show when={!selected() && !error() && !loading() && threads().length === 0}>
            <p class="group-threads__empty">{t("group.threads.empty")}</p>
          </Show>
          <Show when={!selected() && !error() && !loading() && threads().length > 0}>
            <ul class="group-threads__list">
              <For each={threads()}>
                {(summary) => (
                  <li>
                    <button
                      class="group-threads__row"
                      type="button"
                      aria-label={t("group.threads.openRow", { preview: summary.thread.preview })}
                      onClick={() => void open(summary)}
                    >
                      <span class="group-threads__preview">{summary.thread.preview}</span>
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
          <Show when={!selected() && canPost()}>
            <div class="group-threads__composer">
              <textarea
                class="input"
                rows={2}
                value={text()}
                placeholder={t("group.threads.new")}
                onInput={(event) => setText(event.currentTarget.value)}
              />
              <button
                class="btn btn--primary"
                type="button"
                disabled={sending() || text().trim() === ""}
                onClick={() => void send()}
              >
                {sending() ? t("group.threads.sending") : t("group.threads.newAction")}
              </button>
            </div>
          </Show>
        </div>
      </div>
    </div>
  );
}
