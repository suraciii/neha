import { createEffect, createSignal, For, Show } from "solid-js";
import type {
  Account,
  BoardView,
  Bot,
  Commands,
  FileSummary,
  Message,
  TaskView,
  User,
} from "@/shared/api";
import { t } from "@/shared/i18n";
import { canPostBoard } from "@/shared/lib/domain";
import { messageFor } from "@/shared/lib/errors";
import { dateTimeLabel } from "@/shared/lib/format";
import FileCard from "@/shared/ui/FileCard";
import Icon from "@/shared/ui/Icon";
import Markdown from "@/shared/ui/Markdown";
import PageHeader from "@/shared/ui/PageHeader";
import "./BoardThread.css";

interface BoardThreadProps {
  board: BoardView;
  task: TaskView;
  title: string;
  account: Account;
  users: User[];
  bots: Bot[];
  files: Record<string, FileSummary>;
  commands: Commands;
  // Moves when the record reports a Board, Task, or Message change.
  events: number;
  onClose: () => void;
  // The Task's own state changed while the Thread was open.
  onTaskChanged: () => void;
}

// One Task's Thread: its work log, read from the Board's Record. A Board
// Thread follows the same Grants as the Board, so an archived Board or a
// reader without Post sees the log without a composer.
export default function BoardThread(props: BoardThreadProps) {
  const [messages, setMessages] = createSignal<Message[]>([]);
  const [loading, setLoading] = createSignal(true);
  const [error, setError] = createSignal<string | null>(null);
  const [draft, setDraft] = createSignal("");
  const [sending, setSending] = createSignal(false);
  const [sendError, setSendError] = createSignal<string | null>(null);
  let generation = 0;
  let settled = false;
  let lastEvent = props.events;
  let shownThread = "";

  const canReply = () => canPostBoard(props.board, props.account) && !props.board.archived;

  async function load(): Promise<void> {
    const current = ++generation;
    if (!settled) setLoading(true);
    setError(null);
    try {
      const answer = await props.commands.command("conversation_read", {
        conversation: props.board.board,
        thread: props.task.thread,
      });
      if (current !== generation) return;
      settled = true;
      setMessages(Array.isArray(answer) ? answer : []);
      // The answer describes the record before a live reply that may have
      // landed meanwhile; the event counter's next move reads it again.
      lastEvent = props.events;
    } catch (reason) {
      if (current !== generation) return;
      setError(messageFor(reason));
    } finally {
      if (current === generation) setLoading(false);
    }
  }

  createEffect(
    () => [props.board.board, props.task.thread, props.events] as const,
    ([board, thread, events]) => {
      const key = `${board}\u0000${thread}`;
      if (key !== shownThread) {
        // A different Thread starts its own read; the open draft belongs to
        // the one the reader left.
        shownThread = key;
        settled = false;
        setMessages([]);
        setLoading(true);
        setDraft("");
        setSendError(null);
        setError(null);
        lastEvent = events;
        void load();
        return;
      }
      // A quiet event refresh keeps the reader's draft on screen.
      if (events !== lastEvent || !settled) void load();
    },
  );

  function authorName(message: Message): string {
    if (message.author.kind === "user") {
      if (message.author.id === props.account.id) return props.account.display_name;
      return (
        props.users.find((known) => known.id === message.author.id)?.display_name ??
        message.author.id
      );
    }
    return props.bots.find((known) => known.id === message.author.id)?.name ?? message.author.id;
  }

  async function send(event: SubmitEvent) {
    event.preventDefault();
    const text = draft().trim();
    if (text === "" || sending() || !canReply()) return;
    setSending(true);
    setSendError(null);
    try {
      await props.commands.command("message_send", {
        chat: props.board.board,
        text,
        reply_to: props.task.thread,
      });
      setDraft("");
      props.onTaskChanged();
      await load();
    } catch (reason) {
      setSendError(messageFor(reason));
    } finally {
      setSending(false);
    }
  }

  return (
    <section class="board-thread" aria-label={t("boards.taskThread")}>
      <PageHeader
        title={props.title}
        backLabel={t("common.back")}
        onBack={props.onClose}
        actions={
          <span
            class={`state-pill state-pill--${props.task.state === "failed" ? "failed" : "idle"}`}
          >
            <span class="state-pill__dot" aria-hidden="true" />
            {t(`task.state.${props.task.state}`)}
          </span>
        }
      >
        <span class="board-thread__meta">
          {t("boards.threadOwner", {
            name:
              props.users.find((known) => known.id === props.task.owner)?.display_name ??
              props.task.owner,
          })}
          <Show when={props.task.assignee}>
            {(bot) => (
              <span>
                {t("task.assignee")}:{" "}
                {props.bots.find((known) => known.id === bot())?.name ?? bot()}
              </span>
            )}
          </Show>
        </span>
      </PageHeader>
      <div class="board-thread__body">
        <Show when={error()}>
          {(said) => (
            <div class="board-thread__state">
              <p role="alert">{said()}</p>
              <button class="btn btn--quiet" type="button" onClick={() => void load()}>
                {t("boards.retry")}
              </button>
            </div>
          )}
        </Show>
        <Show when={!error() && loading()}>
          <p class="board-thread__state" role="status">
            {t("common.loading")}
          </p>
        </Show>
        <Show when={!error() && !loading()}>
          <Show
            when={messages().length > 0}
            fallback={<p class="board-thread__empty">{t("boards.threadEmpty")}</p>}
          >
            <ol class="board-thread__messages">
              <For each={messages()}>
                {(message) => (
                  <li class="board-thread__message" data-message={message.id}>
                    <header class="board-thread__message-head">
                      <span class="board-thread__author">{authorName(message)}</span>
                      <span class="board-thread__time">{dateTimeLabel(message.at)}</span>
                    </header>
                    <Show
                      when={message.author.kind === "bot"}
                      fallback={<p class="board-thread__text">{message.text}</p>}
                    >
                      <div class="board-thread__markdown">
                        <Markdown text={message.text} />
                      </div>
                    </Show>
                    <Show when={message.card}>
                      {(card) => (
                        <p class="board-thread__card">
                          <Icon name="inbox" size="sm" />
                          {card().question
                            ? t("boards.thread.cardQuestion", { question: card().question ?? "" })
                            : t("boards.thread.card", { kind: card().kind })}
                        </p>
                      )}
                    </Show>
                    <Show when={message.file}>
                      {(file) => <FileCard id={file()} file={props.files[file()] ?? null} />}
                    </Show>
                  </li>
                )}
              </For>
            </ol>
          </Show>
          <Show when={props.board.archived}>
            <p class="board-thread__note">{t("boards.threadArchived")}</p>
          </Show>
          <Show when={!props.board.archived && !canReply()}>
            <p class="board-thread__note">{t("boards.threadReadOnly")}</p>
          </Show>
          <form class="board-thread__composer" onSubmit={(event) => void send(event)}>
            <label class="field board-thread__field">
              <span class="field__label">{t("boards.threadReply")}</span>
              <textarea
                class="input board-thread__input"
                name="board_reply"
                rows={3}
                value={draft()}
                placeholder={t("boards.threadPlaceholder")}
                disabled={!canReply() || sending()}
                onInput={(event) => setDraft(event.currentTarget.value)}
              />
            </label>
            <Show when={sendError()}>
              {(said) => (
                <p class="field__error" role="alert">
                  {said()}
                </p>
              )}
            </Show>
            <div class="board-thread__actions">
              <button
                class="btn btn--primary"
                type="submit"
                disabled={!canReply() || sending() || draft().trim() === ""}
              >
                {sending() ? t("boards.threadSending") : t("boards.threadSend")}
              </button>
            </div>
          </form>
        </Show>
      </div>
    </section>
  );
}
