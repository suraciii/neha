import { createEffect, createMemo, createSignal } from "solid-js";
import type { Message } from "@/shared/api";
import { isRequestClosed } from "../../model/credentials";
import type { ChatViewProps } from "./props";
import { type ChatRow, orderRows } from "./rows";
import type { ChatStatusView } from "./status";

type MessageTimelineProps = Pick<
  ChatViewProps,
  | "account"
  | "activity"
  | "activities"
  | "conversationId"
  | "conversationLoaded"
  | "group"
  | "messages"
  | "status"
  | "focus"
  | "focusMessage"
  | "onFocused"
  | "credentials"
  | "questions"
  | "retiring"
  | "onRetired"
  | "stopped"
> & {
  // A ThreadView reads one Thread through the same row and scroll controller.
  // Absent in the Group Stream, which keeps roots and a locally pinned link.
  thread?: string | null;
};

// The stream's row identity, scroll anchor, and waiting-card position. The
// header can ask this controller to bring the live Card into view, while the
// composer can release a notification anchor after a send.
export function createMessageTimeline(
  props: MessageTimelineProps,
  status: Pick<ChatStatusView, "approvalCards" | "waiting" | "takeover">,
  messages: () => Message[] = () => props.messages,
  focusMessage: () => string | null = () => props.focusMessage,
) {
  // The rows the stream renders. A row follows its Message object: a refresh
  // that answers with the same record keeps the object, so the row — and the
  // open app's frame inside it — is not remounted; a changed Message gets a new
  // row, as it did before. An app Card's row whose Message left the list stays
  // here until its app answers the host's teardown request (or the bounded wait
  // ends), hidden and in its place.
  const [rows, setRows] = createSignal<ChatRow[]>([]);
  // A deep link may name a reply that the Group stream otherwise keeps inside
  // its Thread. Keep that one Message in the stream after the route clears, so
  // the focus effect can still land on it.
  const [pinned, setPinned] = createSignal<string | null>(null);
  createEffect(
    () => focusMessage(),
    (focus) => {
      if (focus) setPinned(focus);
    },
  );
  const visible = () =>
    props.group
      ? props.thread
        ? messages().filter(
            (message) => message.id === props.thread || message.thread_id === props.thread,
          )
        : messages().filter(
            (message) =>
              !message.thread_id || message.thread_id === message.id || message.id === pinned(),
          )
      : messages();
  // The Message ids the Chat holds now. A row whose id is gone is being retired:
  // its app is asked to tear down, and only its own answer lets the row leave.
  const present = createMemo(() => new Set(visible().map((message) => message.id)));
  const retiringRow = (row: ChatRow) => row.app && !present().has(row.id);

  createEffect(
    // The compute phase reads the store's list inside tracking and hands the
    // effect phase plain values, so the row bookkeeping never touches a proxy.
    () =>
      visible().map((message) => ({
        message,
        id: message.id,
        app: message.card?.kind === "app",
      })),
    (messages) => {
      // The snapshot's order is the stream's order, while a row that already
      // shows the same Message keeps its identity — and so does the app's frame
      // inside it.
      setRows((previous) => orderRows(previous, messages));
    },
  );

  // The app answered the teardown request (or the bounded wait ended), so its
  // hidden row may finally leave the stream.
  function removeRow(row: ChatRow) {
    setRows((previous) => previous.filter((entry) => entry !== row));
  }

  // A Chat opened at a named Message holds at that Message. The stream does not
  // run back to the newest Message until the reader sends one of their own.
  const [anchored, setAnchored] = createSignal<string | null>(null);
  let stream: HTMLDivElement | undefined;
  // A new Conversation lands once at its newest Message. After that, only a
  // reader already at the foot is carried along; scrolling up to read history
  // is never interrupted by a new Message or a status change.
  let landed = false;
  let followFoot = true;
  let landedConversation: string | null = null;
  const setStream = (element: HTMLDivElement | undefined) => {
    stream = element;
  };

  createEffect(
    () => ({
      conversation: props.conversationId,
      ready: props.conversationLoaded,
      count: visible().length,
      cards:
        status.approvalCards().length +
        props.credentials.length +
        Object.keys(props.questions).length +
        (status.takeover() === null ? 0 : 1) +
        (props.activity === null ? 0 : 1) +
        (props.stopped === null ? 0 : 1) +
        (props.activities?.length ?? 0),
      focused: props.focus !== null || focusMessage() !== null,
      anchored: anchored(),
    }),
    (state) => {
      if (!state.ready) return;
      if (state.conversation !== landedConversation) {
        landedConversation = state.conversation;
        landed = false;
        followFoot = true;
      }
      // A named Message or Card owns the landing. A reply for another request
      // must not pull the stream to the foot underneath the reader.
      if ((state.count === 0 && state.cards === 0) || state.focused || state.anchored !== null) {
        return;
      }
      if (!landed || followFoot) {
        queueMicrotask(() => {
          if (!stream) return;
          stream.scrollTop = stream.scrollHeight;
          landed = true;
        });
      }
    },
  );

  function onScroll() {
    if (!stream) return;
    followFoot = stream.scrollHeight - stream.scrollTop - stream.clientHeight <= 24;
  }

  // An id comes from a URL, so compare it as a value instead of interpolating
  // it into a selector.
  function findAttribute(name: string, value: string): HTMLElement | undefined {
    if (!stream) return undefined;
    return Array.from(stream.querySelectorAll<HTMLElement>(`[${name}]`)).find(
      (element) => element.getAttribute(name) === value,
    );
  }

  // The waiting card the reader stands on. A card the reader answered leaves
  // the list, and the card that followed it takes its place; the place the
  // reader stood is kept, clamped to the list that remains.
  const [currentId, setCurrentId] = createSignal<string | null>(null);
  const [currentAt, setCurrentAt] = createSignal(0);
  const position = createMemo(() => {
    const list = status.waiting();
    if (list.length === 0) return -1;
    const id = currentId();
    if (id !== null) {
      const found = list.findIndex((approval) => approval.approval === id);
      if (found !== -1) return found;
    }
    return Math.min(currentAt(), list.length - 1);
  });
  const current = createMemo(() => {
    const at = position();
    return at === -1 ? null : (status.waiting()[at] ?? null);
  });

  // The reader moves through the cards that wait. The card the reader picks is
  // the one the stream shows, in the position the stream names.
  function show(at: number) {
    setCurrentAt(at);
    setCurrentId(status.waiting()[at]?.approval ?? null);
  }

  // A card a notification or the attention list named is the one the User came
  // to read, so the Chat brings it into view once the record has delivered it
  // and gives it focus. The stream shows one waiting approval at a time, so the
  // named approval becomes that card before the lookup: the earlier card must
  // not answer for the one picked. The cards arrive with the Chat's reads, so
  // the ask also waits for their count.
  createEffect(
    () => {
      const card = props.focus;
      const ready = props.conversationLoaded;
      const count =
        status.approvalCards().length +
        props.credentials.length +
        Object.keys(props.questions).length;
      const at =
        card && ready ? status.waiting().findIndex((approval) => approval.approval === card) : -1;
      return { card, ready, count, at };
    },
    ({ card: wanted, ready, at }) => {
      if (!wanted || !ready) return;
      if (at !== -1) {
        setCurrentAt(at);
        setCurrentId(wanted);
      }
      // The rows render in the same turn the card's arrival schedules this
      // effect, so the lookup waits for that render rather than reading the
      // stream before it holds the card.
      queueMicrotask(() => {
        const card =
          findAttribute("data-approval", wanted) ??
          findAttribute("data-request", wanted) ??
          findAttribute("data-question", wanted);
        if (!card) {
          props.onFocused();
          return;
        }
        if (typeof card.scrollIntoView === "function") card.scrollIntoView({ block: "center" });
        // The Card is this open's destination. Once the route clears its focus,
        // the ordinary foot follower must not immediately scroll away from it.
        landed = true;
        followFoot = false;
        // Request Cards carry tabindex -1, so the reader lands on the Card the
        // notification named rather than only scrolling past it.
        card.focus();
        props.onFocused();
      });
    },
  );

  // The header's waiting pill takes the reader to the Card that asked. The
  // stream shows one waiting approval at a time, and the credential request
  // Cards stay in the stream, so the Card to bring into view is the live one.
  // The one card the reader can answer now: a Question addressed to them, the
  // open Approval, or a pending Credential request. Both the header's Attention
  // pill and the jump use this answer, so the button never points at nothing.
  function waitTarget(): string | null {
    const approval = current();
    const question = Object.values(props.questions).find(
      (known) =>
        known.acting === props.account.id && !known.decision && !known.expired && !known.closed,
    );
    const request = props.credentials.find((known) => !isRequestClosed(known));
    const wanted = question?.question ?? approval?.approval ?? request?.request ?? null;
    // A takeover Card has no wire identifier of its own; its card is the jump.
    if (wanted === null && status.takeover() !== null) return "\0takeover";
    return wanted;
  }

  function jumpToWait() {
    const wanted = waitTarget();
    if (wanted === null) return;
    queueMicrotask(() => {
      const card =
        wanted === "\0takeover"
          ? (stream?.querySelector<HTMLElement>(".takeover") ?? null)
          : (findAttribute("data-approval", wanted) ??
            findAttribute("data-request", wanted) ??
            findAttribute("data-question", wanted));
      if (!card) return;
      if (typeof card.scrollIntoView === "function") card.scrollIntoView({ block: "center" });
      card.focus();
    });
  }

  // A notification that named a Message opens the Chat at that Message.
  createEffect(
    () => ({
      message: focusMessage(),
      ready: props.conversationLoaded,
      count: visible().length,
    }),
    ({ message, ready }) => {
      if (!message || !ready) return;
      // The rows render in the same turn the Message's arrival schedules this
      // effect, so the lookup waits for that render rather than reading the
      // stream before it holds the row.
      queueMicrotask(() => {
        const row = findAttribute("data-message", message);
        if (!row) {
          props.onFocused();
          return;
        }
        if (typeof row.scrollIntoView === "function") row.scrollIntoView({ block: "center" });
        row.focus();
        setAnchored(message);
        props.onFocused();
      });
    },
  );

  // A view the page is retiring tells the page once its last app closed: only
  // then may the view, and the frames inside it, go.
  createEffect(
    () => props.retiring === true && !rows().some((row) => row.app),
    (settled) => {
      if (settled) props.onRetired?.();
    },
  );

  function joinFoot() {
    setAnchored(null);
    followFoot = true;
    landed = true;
    queueMicrotask(() => {
      if (stream) stream.scrollTop = stream.scrollHeight;
    });
  }

  function pauseFollowFoot() {
    followFoot = false;
    landed = true;
  }

  return {
    rows,
    retiringRow,
    removeRow,
    setStream,
    onScroll,
    position,
    current,
    show,
    jumpToWait,
    hasWaitTarget: () => waitTarget() !== null,
    joinFoot,
    pauseFollowFoot,
  };
}

export type MessageTimelineController = ReturnType<typeof createMessageTimeline>;
