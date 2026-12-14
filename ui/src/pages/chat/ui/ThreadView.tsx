import { createEffect, createMemo, createSignal, onCleanup, Show, untrack } from "solid-js";
import type {
  Group,
  GroupApproval,
  InFlightMode,
  Message,
  MessageRoute,
  QuestionView,
  RunActivity,
  TaskView,
  ThreadSummary,
  VaultRequest,
} from "@/shared/api";
import { t } from "@/shared/i18n";
import { botStateOf } from "@/shared/lib/botState";
import { messageFor } from "@/shared/lib/errors";
import { BackgroundProcessesPill } from "@/shared/ui/BackgroundProcesses";
import Icon from "@/shared/ui/Icon";
import { appContextKey } from "../model/appContext";
import type { ActivityNavigation } from "./ActivityCard";
import { SubagentPanel } from "./chat/ChatHeader";
import Composer from "./chat/Composer";
import { createChatIdentity } from "./chat/identity";
import MessageTimeline from "./chat/MessageTimeline";
import type { ChatViewProps } from "./chat/props";
import { createChatStatus } from "./chat/status";
import { createComposer } from "./chat/useComposer";
import { createMessageTimeline } from "./chat/useMessageTimeline";
import "./ThreadView.css";

type ThreadViewProps = ChatViewProps & {
  group: Group;
  activityNavigation?: ActivityNavigation;
  thread: string;
  summaries: ThreadSummary[];
  tasks: TaskView[];
  titles?: Record<string, string>;
  onPromoteTask: (root: Message) => void;
  onEditTask: (task: TaskView) => void;
  onTaskChanged: () => void;
  onClose: () => void;
  onOpenPage: (page: string) => void;
};

// One Group Thread, opened from Stream, Threads, or a new Thread send. It uses
// the Chat's own timeline and composer so Files, Pages, Apps, Cards, Approvals,
// Questions, identities, and Handoffs keep the same rendering and authority.
export default function ThreadView(props: ThreadViewProps) {
  const [messages, setMessages] = createSignal<Message[]>([]);
  const [loading, setLoading] = createSignal(true);
  const [error, setError] = createSignal<string | null>(null);
  const [draft, setDraft] = createSignal("");
  const [edits, setEdits] = createSignal(0);
  const [sending, setSending] = createSignal(false);
  const [sendError, setSendError] = createSignal<string | null>(null);
  let generation = 0;
  let reloadPending = false;
  const identity = createChatIdentity(props);
  const summary = createMemo(() =>
    props.summaries.find((known) => known.thread.id === props.thread),
  );
  const background = () => summary()?.background ?? [];

  const title = () =>
    summary()?.thread.preview ??
    messages()
      .find((message) => message.id === props.thread)
      ?.text.split("\n")[0] ??
    t("group.threads.label");
  async function load(thread: string, conversation = props.group.id, commands = props.commands) {
    const current = ++generation;
    setLoading(true);
    setError(null);
    try {
      const answer = await commands.command("conversation_read", {
        conversation,
        thread,
      });
      if (current !== generation) return;
      setMessages(Array.isArray(answer) ? answer : []);
      settleLoad();
    } catch (reason) {
      if (current !== generation) return;
      setError(messageFor(reason));
      settleLoad();
    }
  }

  function settleLoad() {
    setLoading(false);
    if (!reloadPending) return;
    reloadPending = false;
    // The read answered with the snapshot it took before the live reply. Read
    // once more so the open Thread lands the Message that arrived in flight.
    queueMicrotask(() => void load(props.thread));
  }

  createEffect(
    () => `${props.group.id}\0${props.thread}`,
    (key) => {
      const split = key.indexOf("\0");
      const group = key.slice(0, split);
      const thread = key.slice(split + 1);
      setMessages([]);
      void load(
        thread,
        group,
        untrack(() => props.commands),
      );
    },
  );
  // The Group record remains authoritative while this Thread is open. A new
  // Message anywhere in the Group is a cheap cue to read this Thread again.
  createEffect(
    () => props.messages.at(-1)?.id,
    (last, previous) => {
      if (previous === undefined || last === previous) return;
      if (untrack(loading)) {
        reloadPending = true;
        return;
      }
      reloadPending = false;
      void untrack(() => load(props.thread, props.group.id, props.commands));
    },
  );
  onCleanup(() => {
    generation += 1;
  });

  const messageIds = createMemo(() => new Set(messages().map((message) => message.id)));
  const runIds = createMemo(
    () =>
      new Set(
        messages().flatMap((message) => [
          ...(message.run ? [message.run] : []),
          ...(message.runs ?? []),
        ]),
      ),
  );
  // The Runs of the Subagents working in this Thread. A Subagent's Run is no
  // Message's Run, so the Thread's own background read is what places its
  // Approval card here. Remember seen Runs per Thread so a live Approval
  // answered before the Space's approval read returns stays anchored after the
  // Subagent finishes and leaves `background()`.
  const seenThreadSubagentRuns = new Map<string, Set<string>>();
  const threadSubagentRuns = createMemo(() => {
    const thread = props.thread;
    let known = seenThreadSubagentRuns.get(thread);
    if (!known) {
      known = new Set<string>();
      seenThreadSubagentRuns.set(thread, known);
    }
    for (const item of background()) known.add(item.run);
    return new Set(known);
  });
  const threadApprovals = (): GroupApproval[] =>
    (props.groupApprovals ?? []).filter((approval) => {
      if ("run" in approval) {
        if (approval.thread) return approval.thread === props.thread;
        // The Acting User's complete Card belongs to the Thread its Run works
        // in, whether that Run is the parent's own or a Subagent of it.
        return runIds().has(approval.run) || threadSubagentRuns().has(approval.run);
      }
      const context = approval as unknown as {
        thread?: unknown;
        thread_id?: unknown;
        root?: unknown;
      };
      const named = [context.thread, context.thread_id, context.root].find(
        (value): value is string => typeof value === "string" && value !== "",
      );
      if (named) return named === props.thread;
      const actions = new Set(
        threadActivities().flatMap((activity) => activity.actions.map((action) => action.action)),
      );
      if (approval.action && actions.has(approval.action)) return true;
      // With one Thread in the Group, an audience projection that carries no
      // identifier still has only one possible root.
      return props.summaries.length === 1;
    });
  const threadQuestions = (): Record<string, QuestionView> =>
    Object.fromEntries(
      Object.entries(props.questions).filter(([, question]) => messageIds().has(question.message)),
    );
  // The credential request Cards of this Thread. A Vault request names the Run
  // that waits, not a Thread, so a Card belongs here the way an Approval does:
  // the Run is one this Thread's Messages started, or a Subagent Run this
  // Thread's background read anchors here.
  const threadCredentials = (): VaultRequest[] =>
    (props.credentials ?? []).filter(
      (request) => runIds().has(request.run) || threadSubagentRuns().has(request.run),
    );
  const threadActivities = (): RunActivity[] =>
    (props.activities ?? []).filter((activity) => runIds().has(activity.run));

  const status = createChatStatus(
    {
      get account() {
        return props.account;
      },
      get group() {
        return props.group;
      },
      get bot() {
        return null;
      },
      get groupApprovals() {
        return threadApprovals();
      },
      get approvals() {
        return [];
      },
      get credentials() {
        return threadCredentials();
      },
      get questions() {
        return threadQuestions();
      },
      get status() {
        return summary()?.status ?? "idle";
      },
      get queue() {
        return null;
      },
      get waiting() {
        return null;
      },
      get waitingRun() {
        return null;
      },
      get groupWaitingOn() {
        return null;
      },
    },
    identity,
  );

  // The Thread header names the state the roster row and the Chat header name:
  // an unanswered Approval, Question, or Credential request first, then work in
  // progress, then idle. The Thread's own projection can lag the Cards, so all
  // of them enter.
  const state = () =>
    botStateOf({
      status: summary()?.status ?? null,
      waiting:
        status.waiting().length > 0 || status.questionWaiting() || status.credentialWaiting(),
    });
  // A failed Thread keeps its own terminal mark; the helper's three tones do not
  // include one.
  const statusTone = () => (summary()?.status === "failed" ? "failed" : state().tone);
  const statusLabel = () => {
    if (summary()?.status === "failed") return t("chat.failed");
    // A Thread names a group-level wait, which may belong to another member,
    // so it keeps the neutral word rather than the Bot row's "on you" line.
    if (state().tone === "attention") return t("chat.waiting.short");
    return state().text ?? t("group.threads.status.idle");
  };

  const timeline = createMessageTimeline(
    {
      get account() {
        return props.account;
      },
      get activity() {
        return null;
      },
      get activities() {
        return threadActivities();
      },
      get conversationId() {
        return `${props.group.id}:${props.thread}`;
      },
      get conversationLoaded() {
        return !loading() && error() === null;
      },
      get group() {
        return props.group;
      },
      get messages() {
        return messages();
      },
      get status() {
        return summary()?.status ?? "idle";
      },
      get focus() {
        return null;
      },
      get focusMessage() {
        return props.focusMessage;
      },
      get onFocused() {
        return props.onFocused;
      },
      get credentials() {
        return threadCredentials();
      },
      get questions() {
        return threadQuestions();
      },
      get retiring() {
        return props.retiring;
      },
      get onRetired() {
        return props.onRetired;
      },
      get stopped() {
        return null;
      },
      get thread() {
        return props.thread;
      },
    },
    status,
  );

  async function send(
    text: string,
    file: File | null,
    route?: MessageRoute,
    inFlightMode?: InFlightMode,
    onSent?: (message: string) => void,
  ) {
    setSending(true);
    setSendError(null);
    try {
      const outcome = await props.onSend(
        text,
        file,
        { ...route, replyTo: route?.replyTo ?? props.thread, thread: props.thread },
        inFlightMode,
        onSent,
      );
      if (outcome === "failed") setSendError(t("group.threads.sendFailed"));
      if (outcome === "unknown") setSendError(t("group.threads.sendUnknown"));
      if (outcome !== "failed") await load(props.thread);
      return outcome;
    } finally {
      setSending(false);
    }
  }

  const composer = createComposer(
    {
      get group() {
        return props.group;
      },
      get bot() {
        return null;
      },
      get submitting() {
        return sending();
      },
      get draft() {
        return draft();
      },
      get edits() {
        return edits();
      },
      get retiring() {
        return props.retiring;
      },
      onDraft: setDraft,
      onEdit: (text) => {
        setEdits((count) => count + 1);
        setDraft(text);
      },
      onSend: send,
    },
    identity,
    () => undefined,
  );

  createEffect(
    () => props.thread,
    () => queueMicrotask(() => composer.focus()),
  );

  const messageProps = (): ChatViewProps => ({
    ...props,
    conversationId: appContextKey(props.group.id, props.thread),
    conversationLoaded: !loading() && error() === null,
    bot: null,
    messages: messages(),
    groupApprovals: threadApprovals(),
    questions: threadQuestions(),
    credentials: threadCredentials(),
    activities: threadActivities(),
    status: summary()?.status ?? "idle",
    queue: null,
    busy: summary()?.status === "working" || summary()?.status === "waiting",
    canStop: false,
    activity: null,
    stopped: null,
    focus: null,
    waiting: null,
    waitingRun: null,
    onSend: send,
  });

  return (
    <section class="thread-view" aria-label={title()}>
      <header class="thread-view__head">
        <button
          class="icon-btn page__back thread-view__back"
          type="button"
          aria-label={props.mobile ? t("chat.back") : t("group.thread.close")}
          title={props.mobile ? t("chat.back") : t("group.thread.close")}
          onClick={props.onClose}
        >
          <Icon name={props.mobile ? "chevron-left" : "x"} size="sm" />
        </button>
        <h2>{title()}</h2>
        <Show when={summary()}>
          <span class={`thread-view__status thread-view__status--${statusTone()}`}>
            {statusLabel()}
          </span>
        </Show>
        {/* The Thread's own processes: the Group container plus this Thread, so
            another Thread's command never shows in this head. */}
        <BackgroundProcessesPill
          commands={props.commands}
          chat={props.group.id}
          thread={props.thread}
        />
        <Show when={background().length > 0}>
          <SubagentPanel
            items={background()}
            commands={props.commands}
            accountId={props.account.id}
            conversationKey={() => `${props.group.id}/${props.thread}`}
          />
        </Show>
      </header>
      <Show when={error()}>
        {(said) => (
          <div class="group-threads__empty">
            <p role="alert">{said()}</p>
            <button class="btn btn--quiet" type="button" onClick={() => void load(props.thread)}>
              {t("group.threads.retry")}
            </button>
          </div>
        )}
      </Show>
      <Show when={sendError()}>
        {(said) => (
          <div class="banner banner--error banner--inchat" role="alert">
            {said()}
          </div>
        )}
      </Show>
      <MessageTimeline
        {...messageProps()}
        activityNavigation={props.activityNavigation}
        thread={props.thread}
        identity={identity}
        status={status}
        timeline={timeline}
        tasks={props.tasks}
        titles={props.titles}
        onPromoteTask={props.onPromoteTask}
        onEditTask={props.onEditTask}
        onTaskChanged={props.onTaskChanged}
        onOpenPage={props.onOpenPage}
        onReply={composer.replyTo}
      />
      <Composer
        {...messageProps()}
        draft={draft()}
        submitting={sending()}
        identity={identity}
        status={status}
        composer={composer}
        placeholder={t("group.threads.reply")}
      />
    </section>
  );
}
