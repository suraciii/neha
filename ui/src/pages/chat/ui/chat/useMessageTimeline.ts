import { createEffect, createMemo, createSignal, flush, onCleanup, untrack } from "solid-js";
import type {
  Account,
  Bot,
  Chat,
  ChatStatus,
  Group,
  Message,
  QuestionView,
  RunActivity,
  VaultRequest,
} from "@/shared/api";
import {
  createFoldController,
  type FoldController,
  foldAutoExpandedGroups,
} from "@/shared/lib/chat";
import type { VoiceSessionWaitKind } from "@/shared/voice";
import type { ChatQuote } from "../../model/chatQuote";
import { isRequestClosed } from "../../model/credentials";
import type { ChatLocateRequest } from "../../model/libraryOrigin";
import { messageHasLocateTarget } from "../../model/libraryOrigin";
import {
  expandRowGroup,
  locateDocumentRow,
  locatePageCard,
  messagePaperTarget,
  revealDocumentFile,
} from "./fileGroups";
import {
  findQuoteRange,
  highlightQuoteRange,
  quoteRangeRect,
  quoteRangeVisible,
  scrollQuoteRangeIntoView,
} from "./quoteLocate";
import { type ChatRow, orderRows } from "./rows";
import type { ChatStatusView } from "./status";
import "./quoteLocate.css";

// The row and scroll controller's flat live source. The view builds it from
// its ports' accessors; a Group Thread supplies its own Conversation fields.
export interface MessageTimelineSource {
  account: Account;
  activity: RunActivity | null;
  activities?: RunActivity[];
  chat?: Chat | null;
  conversationId: string;
  conversationLoaded: boolean;
  // A background read is still refreshing the Conversation, so a deep link
  // must not release a target it has not found yet.
  conversationRevalidating?: boolean;
  // Auxiliary reads are still on their way; a named Card may arrive with them.
  conversationAuxSettled?: boolean;
  group?: Group | null;
  messages: Message[];
  status: ChatStatus;
  focus: string | null;
  focusMessage: string | null;
  onFocused: () => void;
  credentials: VaultRequest[];
  questions: Record<string, QuestionView>;
  retiring?: boolean;
  onRetired?: () => void;
  stopped: RunActivity | null;
  bot?: Bot | null;
  // A ThreadView reads one Thread through the same row and scroll controller.
  // Absent in the Group Stream, which keeps roots and a locally pinned link.
  thread?: string | null;
  // A full-screen phone Thread shares the single Chat's reading controls
  // (back to latest, new-message mark) without turning the whole Group into a
  // single Chat. Desktop split panes leave this off.
  readControls?: boolean;
  onReadQuoteSource?: (message: string) => Promise<void>;
}

// Where the reader stood before a locate moved the Chat away from their
// reading position. One point per visit: later locates keep the first, and the
// Chat forgets it on return, leaving, or switching Conversations.
export interface ChatReturnPoint {
  conversationId: string;
  // The reader was at the foot: returning joins the foot and follows again.
  atFoot: boolean;
  // The stable Message whose top was at `offset` below the stream's own top.
  messageId: string | null;
  offset: number;
}

export type ReadingNoteKey = "chat.locate.missing" | "chat.return.missing" | "chat.quote.missing";

// The stream's row identity, scroll anchor, and waiting-card position. The
// header can ask this controller to bring the live Card into view, while the
// composer can release a notification anchor after a send.
export function createMessageTimeline(
  props: MessageTimelineSource,
  status: Pick<ChatStatusView, "approvalCards" | "waiting" | "controlRequest">,
  messages: () => Message[] = () => props.messages,
  focusMessage: () => string | null = () => props.focusMessage,
  fold: () => FoldController | undefined = () => undefined,
  watchWait: () => VoiceSessionWaitKind | null = () => null,
) {
  // The single Chat's own reading controls. A Group keeps its original stream
  // without the latest/return entries; a full-screen phone Thread opts in
  // separately so it never turns the whole Group into a single Chat.
  const single = () => !props.group;
  const reading = () => single() || props.readControls === true;
  const retiringNow = () => props.retiring === true;
  const localFold = createFoldController();
  const foldController = () => fold() ?? localFold;
  // The rows the stream renders. A row follows its Message object: a refresh
  // that answers with the same record keeps the object, so the row — and the
  // open app's frame inside it — is not remounted; a changed Message gets a new
  // row, as it did before. An app Card's row whose Message left the list stays
  // here until its app answers the host's teardown request (or the bounded wait
  // ends), hidden and in its place.
  const [rows, setRows] = createSignal<ChatRow[]>([]);
  // A hidden Card is still a row until its host finishes retiring it. The
  // stream, header and composer must agree on when to offer first-run setup.
  const hasContent = createMemo(
    () =>
      rows().length > 0 ||
      (props.group ? (props.activities?.length ?? 0) > 0 : props.activity != null) ||
      props.stopped !== null ||
      status.approvalCards().length > 0 ||
      props.credentials.length > 0 ||
      status.controlRequest() !== null,
  );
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
  // The newest Message id the landing and new-message bookkeeping last saw.
  // Loading an older page or prepending a deep link leaves this id unchanged;
  // an appended Message changes it.
  let seenLatestId: string | null = null;
  const [atFoot, setAtFoot] = createSignal(true);
  const [away, setAway] = createSignal(false);
  const [hasNew, setHasNew] = createSignal(false);
  const [latestForced, setLatestForced] = createSignal(false);
  const [returnPoint, setReturnPoint] = createSignal<ChatReturnPoint | null>(null);
  const [readingNote, setReadingNote] = createSignal<ReadingNoteKey | null>(null);
  const [chromeDepth, setChromeDepthSignal] = createSignal({ top: 0, dock: 0 });
  let chromeDepthValue = { top: 0, dock: 0 };
  let noteTimer: number | undefined;
  let flashTimer: number | undefined;
  let releaseQuote: (() => void) | undefined;
  let flashElement: HTMLElement | null = null;
  let readingGeneration = 0;
  const setStream = (element: HTMLDivElement | undefined) => {
    stream = element;
  };

  function clearNoteTimer() {
    if (noteTimer !== undefined) {
      window.clearTimeout(noteTimer);
      noteTimer = undefined;
    }
  }

  function clearReadingNote() {
    clearNoteTimer();
    setReadingNote(null);
  }

  function showReadingNote(key: ReadingNoteKey) {
    clearNoteTimer();
    setReadingNote(key);
    noteTimer = window.setTimeout(() => {
      noteTimer = undefined;
      setReadingNote(null);
    }, 4000);
  }

  function clearFlash() {
    if (flashTimer !== undefined) {
      window.clearTimeout(flashTimer);
      flashTimer = undefined;
    }
    const element = flashElement;
    flashElement = null;
    element?.classList.remove("chat-located");
    element?.removeAttribute("data-located");
    element?.removeAttribute("data-locate-highlight");
  }

  function flashTarget(element: HTMLElement) {
    clearFlash();
    element.classList.add("chat-located");
    element.setAttribute("data-located", "true");
    element.setAttribute("data-locate-highlight", "true");
    flashElement = element;
    flashTimer = window.setTimeout(() => {
      if (flashElement === element) clearFlash();
    }, 1600);
  }

  function clearQuoteMark() {
    releaseQuote?.();
    releaseQuote = undefined;
  }

  // The measured floating chrome, written by the page's ResizeObserver. The
  // stream's own scroll-padding mirrors these depths; visible checks subtract
  // them so deep links, wait cards, and reading anchors never hide behind the
  // capsules.
  function setChromeDepth(top: number, dock: number) {
    const previous = chromeDepthValue;
    if (previous.top === top && previous.dock === dock) return;
    chromeDepthValue = { top, dock };
    untrack(() => {
      setChromeDepthSignal({ top, dock });
      if (watchWait() !== null) measureWatchedWait();
      if (!stream) return;
      const atFootNow =
        followFoot && landed && !props.focus && !focusMessage() && anchored() === null;
      if (atFootNow) {
        queueMicrotask(() => {
          if (stream) stream.scrollTop = stream.scrollHeight;
        });
      } else if (top !== previous.top) {
        stream.scrollTop = Math.max(0, stream.scrollTop + (top - previous.top));
      }
    });
  }

  function resetReadingState() {
    readingGeneration += 1;
    clearFlash();
    clearQuoteMark();
    clearReadingNote();
    setHasNew(false);
    setAway(false);
    setAtFoot(true);
    setLatestForced(false);
    setReturnPoint(null);
    seenLatestId = null;
  }

  createEffect(
    () => props.conversationId,
    (conversation, previous) => {
      if (previous !== undefined && previous !== conversation) resetReadingState();
    },
  );
  createEffect(
    () => props.retiring === true,
    (retiring) => {
      if (retiring) resetReadingState();
    },
  );
  onCleanup(() => {
    readingGeneration += 1;
    clearFlash();
    clearQuoteMark();
    clearNoteTimer();
  });

  createEffect(
    () => ({
      conversation: props.conversationId,
      ready: props.conversationLoaded,
      count: visible().length,
      cards:
        status.approvalCards().length +
        props.credentials.length +
        Object.keys(props.questions).length +
        (status.controlRequest() === null ? 0 : 1) +
        (props.activity === null ? 0 : 1) +
        (props.stopped === null ? 0 : 1) +
        (props.activities?.length ?? 0),
      focused: props.focus !== null || focusMessage() !== null,
      anchored: anchored(),
      latest: visible().at(-1)?.id ?? null,
      single: reading(),
    }),
    (state) => {
      if (!state.ready) return;
      if (state.conversation !== landedConversation) {
        landedConversation = state.conversation;
        landed = false;
        followFoot = true;
        seenLatestId = state.latest;
        if (state.single) {
          setHasNew(false);
          setAway(false);
          setAtFoot(true);
          setLatestForced(false);
        }
      } else if (state.single && landed && state.latest !== null && state.latest !== seenLatestId) {
        // A Message landed at the tail after the reader settled. A new latest
        // Message is news; loading an older page leaves the latest id alone.
        // When the reader was not following (or holds a deep-linked Message),
        // show the news instead of moving their history position.
        const follows = seenLatestId !== null && followFoot && state.anchored === null;
        if (follows) setHasNew(false);
        else {
          setHasNew(true);
          setLatestForced(false);
        }
        seenLatestId = state.latest;
      } else if (state.latest !== null) {
        seenLatestId = state.latest;
      }
      // A named Message or Card owns the landing. A reply for another request
      // must not pull the stream to the foot underneath the reader.
      if ((state.count === 0 && state.cards === 0) || state.focused || state.anchored !== null) {
        return;
      }
      if (!landed || followFoot) {
        queueMicrotask(() => {
          if (!stream || props.conversationId !== state.conversation) return;
          stream.scrollTop = stream.scrollHeight;
          landed = true;
          if (state.single) {
            setHasNew(false);
            setAway(false);
            setAtFoot(true);
            setLatestForced(false);
          }
        });
      }
    },
  );

  // The Group's reply counts load independently of its Messages. Keep the
  // latest row clear of the composer only if the reader was following it;
  // a hidden Group, a deep link or someone reading history owns its place.
  // A trailing card (the digest) can also grow at the foot without a new
  // Message: follow that growth with the same light touch, leaving reading
  // state, return points, and a focused Message untouched.
  function followFootGrowth() {
    if (!landed || !followFoot || !stream?.clientHeight) return;
    if (anchored() !== null || returnPoint() !== null) return;
    if (props.focus || focusMessage() || props.retiring) return;
    if (footGap() > 1) stream.scrollTop = stream.scrollHeight;
  }

  function onGroupResize() {
    // The Group's end-mark keeps its original rule: a held return point does
    // not suppress following a Group reply-count resize, while the digest
    // card's own growth still leaves a return point untouched.
    if (!landed || !followFoot || !stream?.clientHeight || anchored() !== null) return;
    if (props.focus || focusMessage() || props.retiring) return;
    if (footGap() > 1) stream.scrollTop = stream.scrollHeight;
  }

  function onScroll() {
    if (!stream) return;
    const gap = stream.scrollHeight - stream.scrollTop - stream.clientHeight;
    followFoot = gap <= 24;
    if (!reading()) return;
    setAtFoot(followFoot);
    const threshold = Math.max(96, stream.clientHeight * 0.46);
    if (gap > threshold) setAway(true);
    else if (gap <= 24) setAway(false);
    if (followFoot) {
      setHasNew(false);
      setLatestForced(false);
    }
    if (watchWait() !== null && !waitObserved) measureWatchedWait();
  }

  // Reads the stream's settled position after the view moves it (a return or a
  // join), so the latest entry matches where the reader now is even before a
  // later scroll event reaches the handler.
  function syncFootSignals() {
    if (!reading() || !stream) return;
    const gap = footGap();
    const foot = gap <= 24;
    setAtFoot(foot);
    const threshold = Math.max(96, stream.clientHeight * 0.46);
    if (gap > threshold) setAway(true);
    else if (gap <= 24) setAway(false);
    if (foot) {
      setHasNew(false);
      setLatestForced(false);
    }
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
      const authoritative =
        !(props.conversationRevalidating === true) && props.conversationAuxSettled !== false;
      const count =
        status.approvalCards().length +
        props.credentials.length +
        Object.keys(props.questions).length;
      const at =
        card && ready ? status.waiting().findIndex((approval) => approval.approval === card) : -1;
      return { card, ready, authoritative, count, at };
    },
    ({ card: wanted, ready, authoritative, at }) => {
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
          findAttribute("data-question", wanted) ??
          findAttribute("data-wait-card", wanted);
        if (!card) {
          // A cached view still revalidating may receive the Card with the
          // authoritative read; only a settled view may release the target.
          if (authoritative) props.onFocused();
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

  // One source resolves a live wait by kind: whether its projection exists
  // and the scoped Card that holds it. The header takes the first in priority
  // order (Question, live Approval, Credential, takeover); the Voice Dock
  // names its own kind. No caller carries an id sentinel or a raw attribute.
  type LiveWait =
    | { kind: "question"; attribute: "data-question"; id: string }
    | { kind: "approval"; attribute: "data-approval"; id: string }
    | { kind: "credential"; attribute: "data-request"; id: string }
    | { kind: "control_request" };
  const WAIT_ORDER: readonly VoiceSessionWaitKind[] = [
    "question",
    "approval",
    "credential",
    "control_request",
  ];

  // A voice frame carries a kind and a summary, not a Run or Card id. Never
  // guess between concurrent requests, even if their summaries look alike.
  // The header is different: it explicitly navigates the current queue.
  function waitFor(kind: VoiceSessionWaitKind, unique: boolean): LiveWait | null {
    switch (kind) {
      case "question": {
        const pending = Object.values(props.questions).filter(
          (q) => !q.decision && !q.expired && !q.closed,
        );
        if (unique && pending.length !== 1) return null;
        const id = pending.find((q) => q.acting === props.account.id)?.question;
        return id === undefined ? null : { kind, attribute: "data-question", id };
      }
      case "approval": {
        if (unique && status.waiting().length !== 1) return null;
        const id = current()?.approval;
        return id === undefined ? null : { kind, attribute: "data-approval", id };
      }
      case "credential": {
        const pending = props.credentials.filter((request) => !isRequestClosed(request));
        if (unique && pending.length !== 1) return null;
        const id = pending[0]?.request;
        return id === undefined ? null : { kind, attribute: "data-request", id };
      }
      case "control_request":
        return status.controlRequest() !== null ? { kind } : null;
    }
  }

  function resolveWait(kind?: VoiceSessionWaitKind): LiveWait | null {
    if (kind !== undefined) return waitFor(kind, true);
    for (const candidate of WAIT_ORDER) {
      const wait = waitFor(candidate, false);
      if (wait) return wait;
    }
    return null;
  }

  function watchedWait(): LiveWait | null {
    const kind = watchWait();
    return kind === null ? null : resolveWait(kind);
  }

  function hasWaitTarget(kind?: VoiceSessionWaitKind): boolean {
    return resolveWait(kind) !== null;
  }

  function findWaitCard(wait: LiveWait): HTMLElement | null {
    if (!stream) return null;
    if (wait.kind === "control_request") {
      return stream.querySelector<HTMLElement>(".control-request");
    }
    return findAttribute(wait.attribute, wait.id) ?? null;
  }

  // The Card's own controls, not its heading or a disclosure such as Show
  // command: Approval, Question, and takeover Cards keep them in
  // `.approval__actions`; a Credential Card's Open/outcome is in
  // `.credential__trailing`.
  function locateWaitCard(wait: LiveWait): { card: HTMLElement; action: HTMLElement } | null {
    const card = findWaitCard(wait);
    if (card === null || !card.isConnected || card.closest("[hidden]") !== null) return null;
    const action = card.querySelector<HTMLElement>(
      wait.kind === "credential" ? ".credential__trailing" : ".approval__actions",
    );
    return { card, action: action ?? card };
  }

  // The clear reading band: floating chrome covers the outermost screen
  // pixels, and the 4px paper rims stay outside the readable rectangle.
  function clearInsets(): { top: number; bottom: number } {
    const depth = untrack(chromeDepth);
    return {
      top: depth.top > 0 ? depth.top + 4 : 0,
      bottom: depth.dock > 0 ? depth.dock + 4 : 0,
    };
  }

  function waitAreaVisible(action: HTMLElement): boolean {
    if (!stream) return false;
    const view = stream.getBoundingClientRect();
    const rect = action.getBoundingClientRect();
    const inset = clearInsets();
    return (
      view.width > 0 &&
      view.height > 0 &&
      rect.width > 0 &&
      rect.height > 0 &&
      rect.top >= view.top + inset.top &&
      rect.bottom <= view.bottom - inset.bottom &&
      rect.right > view.left &&
      rect.left < view.right
    );
  }

  const [waitVisible, setWaitVisible] = createSignal(false);
  // True while a scoped IntersectionObserver owns the measurement; scroll
  // then never forces the fallback's layout read.
  let waitObserved = false;

  function measureWatchedWait() {
    const wait = watchedWait();
    const located = wait === null ? null : locateWaitCard(wait);
    setWaitVisible(located !== null && waitAreaVisible(located.action));
  }

  createEffect(
    () => {
      const wait = watchedWait();
      if (wait === null) return null;
      return {
        wait,
        loaded: props.conversationLoaded,
        conversation: props.conversationId,
        rows: rows().length,
      };
    },
    (watch) => {
      waitObserved = false;
      setWaitVisible(false);
      if (watch === null) return;
      const wait = watch.wait;
      let disposed = false;
      let observer: IntersectionObserver | null = null;
      const sync = () => {
        if (disposed) return;
        const located = locateWaitCard(wait);
        if (located === null) {
          setWaitVisible(false);
          return;
        }
        // Measure once so the jump never flashes before an observer's async
        // callback; later scrolls rely on the observer alone.
        setWaitVisible(waitAreaVisible(located.action));
        if (typeof IntersectionObserver !== "function" || !stream) return;
        waitObserved = true;
        observer = new IntersectionObserver(
          (entries) => {
            if (disposed) return;
            const entry = entries.at(-1);
            if (!entry) return;
            setWaitVisible(entry.isIntersecting && entry.intersectionRatio >= 0.99);
          },
          { root: stream, threshold: 0.99 },
        );
        observer.observe(located.action);
      };
      // The Card renders in the same turn its wait arrives; observe after the
      // commit with the stream as the only observation root.
      queueMicrotask(sync);
      return () => {
        disposed = true;
        waitObserved = false;
        observer?.disconnect();
        observer = null;
      };
    },
  );

  function waitInView(kind: VoiceSessionWaitKind): boolean {
    return watchedWait()?.kind === kind && waitVisible();
  }

  function jumpToWait(kind?: VoiceSessionWaitKind) {
    const wait = resolveWait(kind);
    if (wait === null) return;
    // The header keeps its original Card landing. A live voice wait scrolls
    // the Card's own actions into view instead, so the controls are reachable;
    // either way focus lands on the Card, never on a decision button.
    const fromVoice = kind !== undefined;
    queueMicrotask(() => {
      if (fromVoice) {
        const active = watchedWait();
        if (active?.kind !== wait.kind) return;
        if (wait.kind !== "control_request" && !("id" in active && active.id === wait.id)) return;
      }
      const located = locateWaitCard(wait);
      if (located === null) return;
      scrollIntoCenter(fromVoice ? located.action : located.card);
      // Focus the Card itself, never its primary decision button.
      if (fromVoice) located.card.focus({ preventScroll: true });
      else located.card.focus();
      if (watchedWait()?.kind === wait.kind) measureWatchedWait();
    });
  }

  function scrollIntoCenter(element: HTMLElement) {
    if (typeof element.scrollIntoView === "function") {
      element.scrollIntoView({ block: "center", inline: "nearest" });
      return;
    }
    if (!stream) return;
    const elementRect = element.getBoundingClientRect();
    const streamRect = stream.getBoundingClientRect();
    const inset = clearInsets();
    const clearTop = streamRect.top + inset.top;
    const clearBottom = streamRect.bottom - inset.bottom;
    const desired = Math.max(0, (clearBottom - clearTop - elementRect.height) / 2);
    stream.scrollTop += elementRect.top - clearTop - desired;
  }

  // The control that gives the located paper real keyboard focus. A row that
  // is itself a control (an image button, a Page Card) takes it; otherwise its
  // own first control does, and a row with none becomes the focus target.
  function focusPaper(target: HTMLElement): HTMLElement {
    let focusable: HTMLElement | null = null;
    if (target.matches("button:not([disabled]), a[href], input, select, textarea, [tabindex]")) {
      focusable = target;
    } else {
      const inner = target.querySelector<HTMLElement>(
        'button:not([disabled]), a[href], input, select, textarea, [tabindex]:not([tabindex="-1"])',
      );
      if (inner && inner.closest("[hidden]") === null) focusable = inner;
    }
    if (focusable === null) {
      if (!target.hasAttribute("tabindex")) target.setAttribute("tabindex", "-1");
      focusable = target;
    }
    if (typeof focusable.focus === "function") focusable.focus({ preventScroll: true });
    return focusable;
  }

  // A notification that named a Message opens the Chat at that Message. A
  // Message whose article is an empty cross-Message continuation lands on its
  // first real row in the sheet instead.
  createEffect(
    () => ({
      message: focusMessage(),
      ready: props.conversationLoaded,
      authoritative: !(props.conversationRevalidating === true),
      count: visible().length,
      conversation: props.conversationId,
    }),
    ({ message, ready, authoritative, conversation }) => {
      if (!message || !ready) return;
      // The rows render in the same turn the Message's arrival schedules this
      // effect, so the lookup waits for that render rather than reading the
      // stream before it holds the row.
      queueMicrotask(() => {
        if (!stream || props.conversationId !== conversation) return;
        const target = messagePaperTarget(stream, message);
        if (!target) {
          // A cached view still revalidating may receive the Message with the
          // authoritative read; only a settled view may release the target.
          if (authoritative) props.onFocused();
          return;
        }
        const land = () => {
          if (props.conversationId !== conversation || !target.isConnected) return;
          scrollIntoCenter(target);
          focusPaper(target);
          setAnchored(message);
          props.onFocused();
        };
        const row = target.closest<HTMLElement>("[data-file]");
        if (row !== null) {
          const reveal = expandRowGroup(row, foldController());
          if (reveal.autoExpanded) {
            void reveal.ready.then(land);
            return;
          }
        }
        land();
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

  function footGap(): number {
    if (!stream) return 0;
    return stream.scrollHeight - stream.scrollTop - stream.clientHeight;
  }

  // The first readable Message at the stream's top edge, with its offset from
  // the stream's top. Empty continuation articles carry no height and are
  // skipped, so the anchor is a stable Message a later return can find again.
  function visibleArticleAnchor(): { messageId: string; offset: number } | null {
    if (!stream) return null;
    const inset = clearInsets();
    const streamTop = stream.getBoundingClientRect().top + inset.top;
    const streamBottom = stream.getBoundingClientRect().bottom - inset.bottom;
    for (const article of Array.from(
      stream.querySelectorAll<HTMLElement>("article[data-message]"),
    )) {
      const rect = article.getBoundingClientRect();
      if (rect.height <= 0) continue;
      if (rect.bottom <= streamTop + 24 || rect.top >= streamBottom) continue;
      const messageId = article.dataset.message;
      if (!messageId || !visible().some((message) => message.id === messageId)) continue;
      return { messageId, offset: rect.top - streamTop };
    }
    return null;
  }

  // Records the reader's place before the first locate. The first locate of a
  // visit owns the return point; later ones keep it. A reader away from the
  // foot whose visible Message cannot be measured has no stable place to return
  // to, so no return point is invented for them.
  function readingPlace(): ChatReturnPoint | null {
    if (!single() || !stream || props.retiring) return null;
    const conversationId = props.conversationId;
    if (footGap() <= 24) {
      return { conversationId, atFoot: true, messageId: null, offset: 0 };
    }
    const anchor = visibleArticleAnchor();
    return anchor && { conversationId, atFoot: false, ...anchor };
  }

  function captureReturnPoint() {
    if (!returnPoint()) setReturnPoint(readingPlace());
  }

  function afterCommit(): Promise<void> {
    return new Promise((resolve) => {
      queueMicrotask(() => {
        flush();
        resolve();
      });
    });
  }

  function focusLatestPaper() {
    if (!stream) return;
    const lastId = visible().at(-1)?.id;
    if (!lastId) return;
    const target = messagePaperTarget(stream, lastId);
    if (target?.isConnected) focusPaper(target);
  }

  function joinFoot() {
    readingGeneration += 1;
    setAnchored(null);
    followFoot = true;
    landed = true;
    if (reading()) {
      setHasNew(false);
      setAway(false);
      setAtFoot(true);
      setLatestForced(false);
      clearFlash();
      clearQuoteMark();
      clearReadingNote();
      setReturnPoint(null);
    }
    queueMicrotask(() => {
      if (stream) stream.scrollTop = stream.scrollHeight;
    });
  }

  // The latest entry joins the foot and gives the keyboard the newest paper,
  // because the entry itself leaves once the reader is at the foot.
  function goLatest() {
    joinFoot();
    const conversation = props.conversationId;
    queueMicrotask(() => {
      if (!stream || props.conversationId !== conversation) return;
      focusLatestPaper();
      if (!stream.contains(document.activeElement)) stream.focus({ preventScroll: true });
    });
  }

  function pauseFollowFoot() {
    followFoot = false;
    landed = true;
  }

  // Locates a Library item's origin inside the loaded single Chat: the exact
  // Message row for a File (including a hidden folded row or a cross-Message
  // sheet row), or the real Page Card for a Page. It records the return point
  // before opening folds or scrolling, and waits for the automatic open to
  // commit before measuring, scrolling, or focusing.
  async function locate(target: ChatLocateRequest): Promise<"ok" | "missing" | "stale"> {
    if (!single() || retiringNow() || !stream) return "stale";
    const conversation = props.conversationId;
    if (target.chatId !== conversation) return "stale";
    const generation = ++readingGeneration;
    clearQuoteMark();
    const message = visible().find((known) => known.id === target.messageId);
    if (!message || message.chat !== conversation || !messageHasLocateTarget(message, target)) {
      showReadingNote("chat.locate.missing");
      return "missing";
    }
    let row: HTMLElement | null = null;
    let card: HTMLElement | null = null;
    if (target.kind === "file") {
      if (target.fileId === undefined) {
        showReadingNote("chat.locate.missing");
        return "missing";
      }
      row = locateDocumentRow(stream, target.messageId, target.fileId);
      if (row === null) {
        showReadingNote("chat.locate.missing");
        return "missing";
      }
    } else {
      if (target.pageId === undefined) {
        showReadingNote("chat.locate.missing");
        return "missing";
      }
      card = locatePageCard(stream, target.messageId, target.pageId);
      if (card === null) {
        showReadingNote("chat.locate.missing");
        return "missing";
      }
    }
    captureReturnPoint();
    if (row !== null && target.fileId !== undefined) {
      const reveal = revealDocumentFile({
        root: stream,
        messageId: target.messageId,
        fileId: target.fileId,
        controller: foldController(),
      });
      await reveal.ready;
    } else {
      await afterCommit();
    }
    if (
      generation !== readingGeneration ||
      props.conversationId !== conversation ||
      retiringNow() ||
      !stream
    ) {
      return "stale";
    }
    let targetElement: HTMLElement | null = null;
    if (target.kind === "file" && target.fileId !== undefined) {
      targetElement = locateDocumentRow(stream, target.messageId, target.fileId);
    } else if (target.kind === "page" && target.pageId !== undefined) {
      const located = locatePageCard(stream, target.messageId, target.pageId);
      if (located !== null) {
        targetElement = located.matches("button, a[href]")
          ? located
          : (located.closest("article") ?? located);
      }
    }
    if (targetElement === null || !targetElement.isConnected) {
      showReadingNote("chat.locate.missing");
      return "missing";
    }
    clearReadingNote();
    scrollIntoCenter(targetElement);
    flashTarget(targetElement);
    focusPaper(targetElement);
    return "ok";
  }

  // A saved excerpt may be opened long after the composer lost its DOM
  // selection. Only the current, usable one-to-one Chat can answer for the
  // Message: the carried Chat, its Bot (or the reader's own Message), and the
  // Message's own author and Chat must all agree before any Range is painted
  // or scroll position is changed. Another Conversation never qualifies.
  function quoteMessage(quote: ChatQuote): Message | null {
    const chat = props.chat;
    const bot = props.bot;
    if (
      !chat ||
      !bot ||
      chat.id !== props.conversationId ||
      chat.bot !== bot.id ||
      chat.bot_usable === false
    ) {
      return null;
    }
    const message = visible().find((known) => known.id === quote.messageId);
    if (!message || message.chat !== props.conversationId) return null;
    const fromBot = message.author.kind === "bot" && message.author.id === bot.id;
    const fromSelf = message.author.kind === "user" && message.author.id === props.account.id;
    return fromBot || fromSelf ? message : null;
  }

  async function locateQuote(quote: ChatQuote): Promise<"ok" | "missing" | "stale"> {
    if (!single() || retiringNow() || !stream || !props.conversationLoaded) return "stale";
    const conversation = props.conversationId;
    const generation = ++readingGeneration;
    const element = stream;
    clearQuoteMark();
    // Prepending a detached Message moves the rest of the stream. Save the
    // anchor beforehand but only offer a return if we actually have to scroll.
    let startingPlace: ChatReturnPoint | null = null;
    if (props.onReadQuoteSource && !props.messages.some((item) => item.id === quote.messageId)) {
      startingPlace = readingPlace();
      await props.onReadQuoteSource(quote.messageId);
    }
    // The sent quote and its source normally share one committed render. This
    // existing commit boundary also lets a just-opened Chat settle before the
    // Range is measured, without a timer or a focus change.
    await afterCommit();
    if (
      generation !== readingGeneration ||
      props.conversationId !== conversation ||
      retiringNow() ||
      stream !== element
    ) {
      return "stale";
    }
    const source = quoteMessage(quote);
    const match = source && findQuoteRange(element, quote, source.text);
    if (!match || quoteRangeRect(match.range) === null) {
      showReadingNote("chat.quote.missing");
      return "missing";
    }
    releaseQuote = highlightQuoteRange(match.range, match.kind === "text" ? 1800 : 2400);
    if (!releaseQuote) flashTarget(match.source);
    clearReadingNote();
    if (quoteRangeVisible(match.range, element)) return "ok";

    if (!returnPoint()) setReturnPoint(startingPlace ?? readingPlace());
    pauseFollowFoot();
    scrollQuoteRangeIntoView(match.range, element);
    return "ok";
  }

  function focusNearestPaper() {
    if (!stream) return;
    const inset = clearInsets();
    const clearTop = stream.getBoundingClientRect().top + inset.top;
    const clearBottom = stream.getBoundingClientRect().bottom - inset.bottom;
    const article = Array.from(stream.querySelectorAll<HTMLElement>("article[data-message]")).find(
      (known) => {
        const rect = known.getBoundingClientRect();
        return rect.height > 0 && rect.bottom > clearTop && rect.top < clearBottom;
      },
    );
    if (article) focusPaper(article);
  }

  // Returns to the single place recorded before the first locate. Groups a
  // locate opened automatically and the reader never touched fold back first;
  // the layout is allowed to settle before the recorded Message and offset are
  // restored. A vanished anchor leaves the reader where they are, says so, and
  // offers the way back to the latest Message instead of searching elsewhere.
  async function returnToPlace(
    trigger?: HTMLElement,
  ): Promise<"returned" | "missing" | "none" | "stale"> {
    const point = returnPoint();
    if (!point || point.conversationId !== props.conversationId || !single() || retiringNow()) {
      return "none";
    }
    const conversation = props.conversationId;
    const generation = ++readingGeneration;
    // A row the keyboard was on holds its document group open while focused;
    // the activation moves focus to the return control (and out of the row)
    // before folding, so the return does not reopen the group it just folded.
    // The allowed microtask lets that focusout handler release its row.
    if (trigger !== undefined && trigger.isConnected && document.activeElement !== trigger) {
      trigger.focus({ preventScroll: true });
    }
    const active = document.activeElement;
    if (
      active instanceof HTMLElement &&
      stream?.contains(active) === true &&
      active.closest("[data-file]") !== null
    ) {
      active.blur();
    }
    await Promise.resolve();
    if (
      generation !== readingGeneration ||
      props.conversationId !== conversation ||
      retiringNow()
    ) {
      return "stale";
    }
    setReturnPoint(null);
    clearFlash();
    clearQuoteMark();
    clearReadingNote();
    foldAutoExpandedGroups(foldController());
    await afterCommit();
    if (
      generation !== readingGeneration ||
      props.conversationId !== conversation ||
      retiringNow()
    ) {
      return "stale";
    }
    if (point.atFoot) {
      followFoot = true;
      landed = true;
      setHasNew(false);
      setAway(false);
      setAtFoot(true);
      setLatestForced(false);
      if (stream) {
        stream.scrollTop = stream.scrollHeight;
        queueMicrotask(() => {
          if (generation !== readingGeneration) return;
          focusLatestPaper();
        });
      }
      return "returned";
    }
    if (!stream || point.messageId === null) return missingReturn();
    const target = messagePaperTarget(stream, point.messageId);
    if (target === null || !target.isConnected) return missingReturn();
    const inset = clearInsets();
    const clearTop = stream.getBoundingClientRect().top + inset.top;
    const current = target.getBoundingClientRect().top - clearTop;
    stream.scrollTop += current - point.offset;
    syncFootSignals();
    focusPaper(target);
    return "returned";
  }

  function missingReturn(): "missing" {
    showReadingNote("chat.return.missing");
    setLatestForced(true);
    focusNearestPaper();
    return "missing";
  }

  return {
    rows,
    hasContent,
    retiringRow,
    removeRow,
    setStream,
    onScroll,
    onGroupResize,
    followFootGrowth,
    position,
    current,
    show,
    jumpToWait,
    hasWaitTarget,
    waitInView,
    joinFoot,
    goLatest,
    pauseFollowFoot,
    // Single-Chat reading entries: the latest/return entry, the first return
    // point, and the locate operation the Library asks for.
    hasNew,
    away,
    atFoot,
    returnPoint,
    showLatest: () => reading() && returnPoint() === null && (hasNew() || away() || latestForced()),
    returnsEnabled: reading,
    chromeDepth,
    setChromeDepth,
    readingNote,
    locate,
    locateQuote,
    returnToPlace,
  };
}

export type MessageTimelineController = ReturnType<typeof createMessageTimeline>;
