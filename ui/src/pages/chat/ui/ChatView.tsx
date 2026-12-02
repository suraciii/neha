import type { Accessor, Component } from "solid-js";
import {
  createEffect,
  createMemo,
  createSignal,
  createUniqueId,
  For,
  Match,
  Show,
  Switch,
} from "solid-js";
import type {
  Account,
  Approval,
  ApprovalAudienceView,
  Bot,
  ChatStatus,
  Commands,
  Computer,
  FileSummary,
  Group,
  GroupApproval,
  Message,
  MessageRoute,
  NotificationScope,
  QuestionDecision,
  QuestionView,
  RunActivity,
  RunProgress,
  RunWait,
  SendOutcome,
  User,
  VaultRequest,
} from "@/shared/api";
import { formatBytes } from "@/shared/api";
import { locale, t } from "@/shared/i18n";
import { dayLabel, timeOfDay } from "@/shared/lib/format";
import Avatar from "@/shared/ui/Avatar";
import BotAvatar from "@/shared/ui/BotAvatar";
import Icon from "@/shared/ui/Icon";
import MemberPictures from "@/shared/ui/MemberPictures";
import { isAudienceApproval, isWaitingApproval } from "../model/approvals";
import { cardFile } from "../model/cards";
import { createNotificationMuteToggle } from "../model/notifications";
import ActivityCard from "./ActivityCard";
import AppCard from "./AppCard";
import ApprovalCard from "./ApprovalCard";
import CardPlaceholder from "./CardPlaceholder";
import CredentialCard from "./CredentialCard";
import FileCard from "./FileCard";
import GroupActionDialog, { type GroupAction } from "./GroupActionDialog";
import GroupApprovalCard from "./GroupApprovalCard";
import GroupMembers from "./GroupMembers";
import "./ChatView.css";
import PageCard from "./PageCard";
import PageViewer from "./PageViewer";
import QuestionCard from "./QuestionCard";
import type { ScreenPanelProps } from "./ScreenPanel";
import TakeoverCard from "./TakeoverCard";

// The frame buffer client is only needed once the reader opens a screen. Keep
// it out of the first shell and its modulepreload list, where it would compete
// with the Chat the reader is actually waiting for. A failed chunk is a
// recoverable Screen failure, not a reactive halt.
type ScreenPanelComponent = Component<ScreenPanelProps>;

interface ChatViewProps {
  account: Account;
  // The Space's Users, so the Page viewer may offer the owner the people a
  // Page can be shared with.
  users: User[];
  // The command transport the Chat's Page Cards and Page viewer read through.
  commands: Commands;
  // Moves when the record reports a Page change. Every Page Card, and the Page
  // viewer while it is open, reads its Page again when it moves.
  pageEvents: number;
  bot: Bot | null;
  group?: Group | null;
  bots?: Bot[];
  groupApprovals?: GroupApproval[];
  activities?: RunActivity[];
  groupWaitingOn?: string | null;
  computer: Computer | null;
  messages: Message[];
  files: Record<string, FileSummary>;
  // The Chat's approval cards: those still waiting and the ones answered here.
  // The stream shows the waiting ones one at a time, in the order they arrived.
  approvals: Approval[];
  // The Chat's credential request cards: those still waiting and the ones
  // answered here.
  credentials: VaultRequest[];
  questions: Record<string, QuestionView>;
  // A command is in flight; the composer waits for its answer.
  submitting: boolean;
  // What the Chat is doing, from the merged projection of its Runs. The
  // header, its marks, and the composer all read this one word, so a Run the
  // page does not follow still shows in the Chat.
  status: ChatStatus;
  // The followed Run waits; the Chat shows the place it holds.
  queue: RunProgress | null;
  // A Run of this Chat is active, whether or not this page follows it. The
  // composer stays live: a Message sent now redirects that Run.
  busy: boolean;
  // The followed Run works or waits, so it can be stopped.
  canStop: boolean;
  // The followed Run's stop is on its way to the Space.
  stopping: boolean;
  // Stops the followed Run. It answers no approval and sends no Message.
  onStop: () => void;
  // The followed Run's tool activity, while it has any.
  activity: RunActivity | null;
  // The last Run this Chat stopped, if any: one quiet row that shows the end.
  stopped: RunActivity | null;
  // The card the User asked to see, an approval or a credential request, so the
  // Chat scrolls to it.
  focus: string | null;
  // The page is at a phone width: the composer speaks to the Bot the way the
  // iOS app does ("Ask {name}") instead of "Message {name}".
  mobile?: boolean;
  // The Message a notification named, so the Chat scrolls to it.
  focusMessage: string | null;
  onFocused: () => void;
  // Whether the reader has the Bot's screen open beside the Messages.
  screenOpen: boolean;
  onScreenToggle: () => void;
  // Why the followed Run waits for the User's screen: its screen is held, or
  // its Bot asked the User to take control.
  waiting: RunWait | null;
  // The Run the Space names as the Chat's, which is the Run to answer.
  waitingRun: string | null;
  // The User accepted a takeover request: the panel claims the screen when its
  // picture is live.
  claim: boolean;
  // The panel holds the screen, so the page may clear the request.
  onClaimed: () => void;
  // The User answered a takeover request; the page sends it.
  takeoverPending: boolean;
  onTakeover: (run: string, takeControl: boolean) => void;
  // The approval whose answer is on its way to the Space.
  deciding: string | null;
  // The credential request whose answer is on its way to the Space.
  answering: string | null;
  decidingQuestion: string | null;
  error: string | null;
  // The draft the composer holds for this Chat. The page keeps one per Chat, so
  // a Chat the User returns to shows the text they left in it.
  draft: string;
  // How many edits the User made to that draft. The page counts them, so a send
  // that sent nothing tells the text it was given from text the User has
  // written since, in this Chat or in a later visit of it.
  edits: number;
  // Writes that draft without counting an edit: the empty text a send leaves,
  // and the text a send that sent nothing puts back.
  onDraft: (text: string) => void;
  // A User's own edit of that draft: what they type, and what a suggestion fills
  // in. The page counts these, so a later send knows the text moved on.
  onEdit: (text: string) => void;
  // What a send left behind, so the composer knows whether to take its Message
  // back. `unknown` means the client cannot confirm the delivery, so the draft
  // stays where the User left it.
  onSend: (text: string, file: File | null, route?: MessageRoute) => Promise<SendOutcome>;
  onChangeMember?: (
    member: Group["members"][number]["member"],
    add: boolean,
  ) => Promise<string | null>;
  onGroupAction?: (action: GroupAction) => Promise<string | null>;
  notificationBusy?: (scope: NotificationScope) => boolean;
  notificationMuted?: (scope: NotificationScope) => boolean;
  onNotificationMute?: (scope: NotificationScope, muted: boolean) => Promise<boolean>;
  onDecide: (approval: Approval, allow: boolean, lasting: boolean) => void;
  onDecideQuestion: (question: QuestionView, decision: QuestionDecision) => void;
  // Saves the value the User typed for one request. The value leaves with the
  // command and is never kept on this page.
  onSaveCredential: (request: VaultRequest, value: string) => void;
  // Declines one credential request, so its Run ends.
  onDeclineCredential: (request: VaultRequest) => void;
  // The reader allows every card that still waits, one answer after another.
  // The page sends the answers, because one answer at a time is its own rule.
  onAllowAll: (approvals: Approval[]) => void;
  onBack: () => void;
  // Opens the Bot's own page from the Chat's header. The page belongs to the
  // Bot, so its name is the way to it.
  onBot: () => void;
  // The reader left this Chat: the view is kept mounted, hidden by the page,
  // until every app in it answered the host's teardown request (or the page's
  // bounded wait ends). Its card rows close through the same `closing` path a
  // Message the Chat retired uses, so no frame is removed before it answers.
  retiring?: boolean;
  // The leaving view has no app row left to wait for, so the page may take it —
  // and the frames inside it — away.
  onRetired?: () => void;
}

const suggestions = [
  "chat.suggestion.hello",
  "chat.suggestion.work",
  "chat.suggestion.plan",
] as const;

// How long a silence may sit between two Messages before the stream opens a new
// time group. The reference groups a span of turns under one centred time; a
// lull is what makes the next span a new one. A Bot and the User answering each
// other in a burst stay under one group.
const TIME_GROUP_GAP_MS = 5 * 60 * 1000;

// One row of the Chat's stream. The Message keeps the identity the reads gave
// it, so a refresh that answers with the same record keeps the row — and the
// open app's frame inside it — mounted. An app Card's row outlives its Message
// for the moment the app needs to answer the host's teardown request: the Chat
// cannot remove the frame's DOM without killing the document, so the row stays
// in place, hidden, until the app answers or the bounded wait ends.
interface ChatRow {
  message: Message;
  // Plain copies of what the row's bookkeeping needs. The effect phase must not
  // read a store proxy: a reactive read there is untracked and would never
  // update, and the Message object is the identity the row renders.
  id: string;
  // Whether the row holds an app: only that row has a document whose teardown
  // the Chat must let finish before the row leaves.
  app: boolean;
}

// One Message a snapshot lists, as the stream must show it.
interface ChatRowSource {
  message: Message;
  id: string;
  app: boolean;
}

// The rows the stream renders for a snapshot of Messages, reusing the row — and
// with it the AppCard and the app's document — by Message id. The snapshot's
// order always wins: a live event may show a later Message before a read
// supplies an earlier one, and once the authoritative read arrives the earlier
// Message belongs above the later one, not after it. A row whose Message is gone
// but whose app has not answered the host's teardown request keeps its place in
// the stream (or waits after the snapshot's rows), because its frame must stay
// attached to answer.
function orderRows(previous: ChatRow[], snapshot: ChatRowSource[]): ChatRow[] {
  const known = new Map(previous.map((row) => [row.id, row]));
  const listed = new Set(snapshot.map((entry) => entry.id));
  const rows = snapshot.map((entry) => {
    const row = known.get(entry.id);
    return row && row.message === entry.message && row.app === entry.app
      ? row
      : { message: entry.message, id: entry.id, app: entry.app };
  });
  const retired = previous.filter((row) => row.app && !listed.has(row.id));
  if (retired.length === 0) return rows;
  for (const row of retired) {
    const at = previous.indexOf(row);
    let anchor: string | null = null;
    for (let index = at + 1; index < previous.length; index += 1) {
      const candidate = previous[index];
      if (candidate && listed.has(candidate.id)) {
        anchor = candidate.id;
        break;
      }
    }
    const position = anchor === null ? -1 : rows.findIndex((entry) => entry.id === anchor);
    rows.splice(position === -1 ? rows.length : position, 0, row);
  }
  return rows;
}

export default function ChatView(props: ChatViewProps) {
  const [screenPanel, setScreenPanel] = createSignal<ScreenPanelComponent | null>(null);
  const [screenPanelFailed, setScreenPanelFailed] = createSignal(false);
  createEffect(
    () => {
      const bot = props.bot;
      if (!props.screenOpen || !bot) return null;
      return { id: bot.id };
    },
    (request) => {
      if (!request) return;
      setScreenPanelFailed(false);
      void import("./ScreenPanel")
        .then((module) => {
          setScreenPanel(() => module.default);
        })
        .catch(() => {
          setScreenPanelFailed(true);
        });
    },
  );

  const [attachment, setAttachment] = createSignal<File | null>(null);
  const [membersOpen, setMembersOpen] = createSignal(false);
  const [groupAction, setGroupAction] = createSignal<GroupAction | null>(null);
  const groupNotifications = createNotificationMuteToggle({
    muted: () =>
      props.group !== null &&
      props.group !== undefined &&
      (props.notificationMuted?.({ kind: "group", group: props.group.id }) ?? false),
    busy: () =>
      props.group !== null &&
      props.group !== undefined &&
      (props.notificationBusy?.({ kind: "group", group: props.group.id }) ?? false),
    change: (muted) =>
      props.group !== null && props.group !== undefined && props.onNotificationMute !== undefined
        ? props.onNotificationMute({ kind: "group", group: props.group.id }, muted)
        : Promise.resolve(false),
  });
  const [mentionOpen, setMentionOpen] = createSignal(false);
  const [mentionQuery, setMentionQuery] = createSignal("");
  const [mentions, setMentions] = createSignal<string[]>([]);
  const [allBots, setAllBots] = createSignal(false);
  const [reply, setReply] = createSignal<Message | null>(null);
  // The Page the viewer shows, and the control that opened it so closing the
  // viewer gives the keyboard back. The viewer is an overlay: the Chat stays
  // mounted underneath with its draft and scroll.
  const [openPage, setOpenPage] = createSignal<string | null>(null);
  let pageTrigger: HTMLElement | null = null;
  let stream: HTMLDivElement | undefined;
  let composer: HTMLTextAreaElement | undefined;
  let picker: HTMLInputElement | undefined;

  // The rows the stream renders. A row follows its Message object: a refresh
  // that answers with the same record keeps the object, so the row — and the
  // open app's frame inside it — is not remounted; a changed Message gets a new
  // row, as it did before. An app Card's row whose Message left the list stays
  // here until its app answers the host's teardown request (or the bounded wait
  // ends), hidden and in its place.
  const [rows, setRows] = createSignal<ChatRow[]>([]);
  // The Message ids the Chat holds now. A row whose id is gone is being retired:
  // its app is asked to tear down, and only its own answer lets the row leave.
  const present = createMemo(() => new Set(props.messages.map((message) => message.id)));
  const retiring = (row: ChatRow) => row.app && !present().has(row.id);

  createEffect(
    // The compute phase reads the store's list inside tracking and hands the
    // effect phase plain values, so the row bookkeeping never touches a proxy.
    () =>
      props.messages.map((message) => ({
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

  // A Page Card opens the Page's current version. The Card itself names only
  // the version its Message showed, and never asks for content.
  function showPage(page: string) {
    pageTrigger = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    setOpenPage(page);
  }

  function closePage() {
    setOpenPage(null);
    queueMicrotask(() => pageTrigger?.focus());
  }

  // A view the page is retiring takes its overlay with it, so a hidden Chat
  // never keeps a viewer over the surface that replaced it.
  createEffect(
    () => props.retiring,
    (leaving) => {
      if (leaving) setOpenPage(null);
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

  // The visit this composer belongs to: one mount, one visit of the Chat. The
  // page keeps a view mounted — hidden — while its apps answer the host's
  // teardown request, so a Chat the reader leaves and returns to reuses this
  // very composer, and each leave starts a new visit.
  const [visit, setVisit] = createSignal(0);

  // A Chat opened at a named Message holds at that Message. The stream does not
  // run back to the newest Message until the reader sends one of their own.
  const [anchored, setAnchored] = createSignal<string | null>(null);

  // The reader left this Chat, and its view stays mounted — hidden — while its
  // apps answer the host's teardown request. A File the composer picked belongs
  // to the visit that just ended, so it goes now rather than when the frame
  // unmounts: a quick return reuses this very composer. The draft is the page's
  // own, and it stays for the Chat.
  createEffect(
    () => props.retiring,
    (leaving) => {
      if (!leaving) return;
      setVisit((count) => count + 1);
      setAttachment(null);
      setMentionOpen(false);
      setReply(null);
      setMembersOpen(false);
    },
  );

  createEffect(
    () => ({ count: props.messages.length, status: props.status }),
    () => {
      // A Chat that opened at a Message holds at it; a reply for another request
      // must not pull the stream to the foot underneath the reader.
      if (props.focusMessage !== null || anchored() !== null) return;
      queueMicrotask(() => {
        if (stream) stream.scrollTop = stream.scrollHeight;
      });
    },
  );

  // An id comes from a URL, so compare it as a value instead of interpolating
  // it into a selector.
  function findAttribute(name: string, value: string): HTMLElement | undefined {
    if (!stream) return undefined;
    return Array.from(stream.querySelectorAll<HTMLElement>(`[${name}]`)).find(
      (element) => element.getAttribute(name) === value,
    );
  }

  // The cards that still wait and can still be answered. A card the page marks
  // expired keeps its outcome and leaves this list: it offers no answer.
  const approvalCards = (): GroupApproval[] =>
    props.group ? (props.groupApprovals ?? []) : props.approvals;
  const waiting = createMemo(() =>
    approvalCards().filter((approval) => isWaitingApproval(approval) && approval.expired !== true),
  );
  // The cards the stream shows in its place: the answered ones and the expired
  // ones, in the order they arrived. They keep their outcome and no actions.
  const ended = createMemo(() =>
    approvalCards().filter((approval) => !isWaitingApproval(approval) || approval.expired === true),
  );

  // The waiting card the reader stands on. A card the reader answered leaves
  // the list, and the card that followed it takes its place; the place the
  // reader stood is kept, clamped to the list that remains.
  const [currentId, setCurrentId] = createSignal<string | null>(null);
  const [currentAt, setCurrentAt] = createSignal(0);
  const position = createMemo(() => {
    const list = waiting();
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
    return at === -1 ? null : (waiting()[at] ?? null);
  });

  // A card a notification or the attention list named is the one the User came
  // to read, so the Chat brings it into view once the record has delivered it
  // and gives it focus. The stream shows one waiting approval at a time, so the
  // named approval becomes that card before the lookup: the earlier card must
  // not answer for the one picked. The cards arrive with the Chat's reads, so
  // the ask also waits for their count.
  createEffect(
    () => ({
      card: props.focus,
      count:
        approvalCards().length + props.credentials.length + Object.keys(props.questions).length,
    }),
    ({ card: wanted }) => {
      if (!wanted) return;
      const at = waiting().findIndex((approval) => approval.approval === wanted);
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
        if (!card) return;
        if (typeof card.scrollIntoView === "function") card.scrollIntoView({ block: "center" });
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
  function jumpToWait() {
    const approval = current();
    const question = Object.values(props.questions).find(
      (known) =>
        known.acting === props.account.id && !known.decision && !known.expired && !known.closed,
    );
    const request = props.credentials.find(
      (known) => known.saved !== true && known.declined !== true,
    );
    const wanted = question?.question ?? approval?.approval ?? request?.request ?? null;
    if (wanted === null) return;
    queueMicrotask(() => {
      const card =
        findAttribute("data-approval", wanted) ??
        findAttribute("data-request", wanted) ??
        findAttribute("data-question", wanted);
      if (!card) return;
      if (typeof card.scrollIntoView === "function") card.scrollIntoView({ block: "center" });
      card.focus();
    });
  }

  // A notification that named a Message opens the Chat at that Message.
  createEffect(
    () => ({ message: props.focusMessage, count: props.messages.length }),
    ({ message }) => {
      if (!message) return;
      // The rows render in the same turn the Message's arrival schedules this
      // effect, so the lookup waits for that render rather than reading the
      // stream before it holds the row.
      queueMicrotask(() => {
        const row = findAttribute("data-message", message);
        if (!row) return;
        if (typeof row.scrollIntoView === "function") row.scrollIntoView({ block: "center" });
        row.focus();
        setAnchored(message);
        props.onFocused();
      });
    },
  );

  const botOf = (id: string) => props.bots?.find((known) => known.id === id) ?? null;
  const botNameOf = (id: string) => {
    const known = botOf(id);
    if (known) return known.name;
    const deleted = props.group?.deleted_bots?.find((bot) => bot.bot === id);
    return deleted ? t("group.botDeleted", { name: deleted.name }) : t("group.member");
  };
  const userNameOf = (id: string) =>
    id === props.account.id
      ? props.account.display_name
      : (props.users.find((known) => known.id === id)?.display_name ?? t("group.member"));
  const authorName = (message: Message) =>
    message.author.kind === "bot"
      ? props.bot?.id === message.author.id
        ? props.bot.name
        : botNameOf(message.author.id)
      : userNameOf(message.author.id);
  const groupMembers = (): { kind: "user" | "bot"; id: string; name: string }[] =>
    props.group?.members.flatMap<{ kind: "user" | "bot"; id: string; name: string }>((known) => {
      if (known.member.kind === "bot") {
        const bot = botOf(known.member.id);
        return bot ? [{ kind: "bot" as const, id: bot.id, name: bot.name }] : [];
      }
      return [
        {
          kind: "user" as const,
          id: known.member.id,
          name: userNameOf(known.member.id),
        },
      ];
    }) ?? [];
  const mentionMatches = () => {
    const query = mentionQuery().trim().toLocaleLowerCase();
    return groupMembers()
      .filter((member) => member.name.toLocaleLowerCase().includes(query))
      .sort((left, right) => left.name.localeCompare(right.name));
  };

  function edit(value: string) {
    props.onEdit(value);
    if (!props.group) return;
    setMentions((current) =>
      current.filter((id) => {
        const member = groupMembers().find((known) => known.id === id);
        return member === undefined || value.includes(`@${member.name}`);
      }),
    );
    if (allBots() && !value.includes("@all")) setAllBots(false);
    const caret = composer?.selectionStart ?? value.length;
    const before = value.slice(0, caret);
    const match = /(?:^|\s)@([^\s@]*)$/.exec(before);
    if (match) {
      setMentionQuery(match[1] ?? "");
      setMentionActive(0);
      setMentionOpen(true);
    } else {
      setMentionOpen(false);
      setMentionQuery("");
    }
  }

  function insertMention(name: string) {
    const token = `@${name} `;
    const caret = composer?.selectionStart ?? props.draft.length;
    const before = props.draft.slice(0, caret);
    const match = /(?:^|\s)@([^\s@]*)$/.exec(before);
    const start = match ? caret - (match[1]?.length ?? 0) - 1 : caret;
    const separator = !match && start > 0 && !/\s$/.test(props.draft.slice(0, start)) ? " " : "";
    const next = `${props.draft.slice(0, start)}${separator}${token}${props.draft.slice(caret)}`;
    props.onEdit(next);
    setMentionOpen(false);
    setMentionQuery("");
    queueMicrotask(() => {
      composer?.focus();
      composer?.setSelectionRange(next.length, next.length);
    });
  }

  function chooseMention(member: { kind: "user" | "bot"; id: string; name: string }) {
    setMentions((current) => (current.includes(member.id) ? current : [...current, member.id]));
    insertMention(member.name);
  }

  function chooseAllBots() {
    setAllBots(true);
    insertMention("all");
  }

  function chooseActiveMention() {
    const members = mentionMatches();
    if (mentionActive() < members.length) {
      const member = members[mentionActive()];
      if (member) chooseMention(member);
    } else {
      chooseAllBots();
    }
  }

  function replyTo(message: Message) {
    setReply(message);
    queueMicrotask(() => composer?.focus());
  }

  const canSend = () =>
    !props.submitting &&
    (!!props.bot || !!props.group) &&
    (props.draft.trim() !== "" || attachment() !== null);

  // How many requests a waiting Run has ahead. A running Run shows the Bot
  // working instead, so the two never show together.
  const queueLabel = (): string | null => {
    const queue = props.queue;
    if (queue?.status !== "queued") return null;
    // The running run holds place 1, so place N has N - 1 requests ahead.
    const ahead = Math.max((queue.position ?? 1) - 1, 0);
    if (ahead === 0) return t("chat.queue.queued");
    return t(ahead === 1 ? "chat.queue.waiting.one" : "chat.queue.waiting.many", { count: ahead });
  };

  async function send(event?: SubmitEvent) {
    event?.preventDefault();
    const text = props.draft;
    const file = attachment();
    // The visit and the edit count this send belongs to. A File belongs to the
    // visit that picked it, and text the User has written since moved the draft
    // on, so neither is put back over what the composer holds now.
    const started = visit();
    const edits = props.edits;
    if (!canSend()) return;
    // The reader joins the conversation at the foot again.
    setAnchored(null);
    props.onDraft("");
    setAttachment(null);
    const route: MessageRoute | undefined = props.group
      ? {
          mentions: mentions(),
          allBots: allBots(),
          replyTo: reply()?.id ?? null,
        }
      : undefined;
    const outcome = await props.onSend(text.trim(), file, route);
    // Nothing left the composer, so it takes its text back: the text it was
    // given, and only while the User has written nothing since.
    if (outcome === "failed" && props.edits === edits) {
      props.onDraft(text);
      if (visit() === started) setAttachment(file);
    } else if (outcome !== "failed") {
      setMentions([]);
      setAllBots(false);
      setReply(null);
      setMentionOpen(false);
    }
    if (composer) composer.focus();
  }

  function onKeyDown(event: KeyboardEvent) {
    if (event.isComposing || event.keyCode === 229) return;
    if (mentionOpen() && (event.key === "ArrowDown" || event.key === "ArrowUp")) {
      event.preventDefault();
      const total = mentionMatches().length + 1;
      setMentionActive((current) =>
        event.key === "ArrowDown" ? (current + 1) % total : (current - 1 + total) % total,
      );
      return;
    }
    if (mentionOpen() && event.key === "Enter" && !event.shiftKey) {
      event.preventDefault();
      chooseActiveMention();
      return;
    }
    if (event.key === "Escape" && mentionOpen()) {
      event.preventDefault();
      setMentionOpen(false);
      return;
    }
    if (event.key === "Enter" && !event.shiftKey) {
      event.preventDefault();
      void send();
    }
  }

  function pick(event: Event) {
    const input = event.currentTarget as HTMLInputElement;
    setAttachment(input.files?.[0] ?? null);
    // Clearing lets the same file be picked again after it is removed.
    input.value = "";
  }

  // The reader moves through the cards that wait. The card the reader picks is
  // the one the stream shows, in the position the stream names.
  function show(at: number) {
    setCurrentAt(at);
    setCurrentId(waiting()[at]?.approval ?? null);
  }

  // What the wait is for: an Approval names no screen wait, so only a Run
  // waiting for its screen carries one.
  const waitingReason = () => (waitingForAnswer() && props.waiting ? props.waiting.reason : null);
  // The attention pill and the composer name the wait in the reader's words.
  const attention = () => {
    if (waitingReason() === "takeover") {
      return { long: t("chat.waiting.takeover"), short: t("chat.waiting.takeover.short") };
    }
    if (waitingReason() === "control") {
      return { long: t("chat.waiting.control"), short: t("chat.waiting.control.short") };
    }
    return { long: waitingLabel(), short: t("chat.waiting.short") };
  };
  // The Card the User answers: a takeover request, including one the User
  // accepted and has not claimed the screen for. A request answered Not now
  // is over.
  const takeover = () => {
    const run = props.waitingRun;
    const wait = props.waiting;
    if (!run || !wait || wait.reason !== "takeover" || wait.answer === "not_now") return null;
    return { run, text: wait.text ?? null, accepted: wait.answer === "take_control" };
  };

  const title = () => props.group?.name ?? props.bot?.name ?? t("chat.title");
  const botName = () => props.bot?.name ?? "Bot";
  // What the Chat waits for: an approval, a credential request, or the Bot's
  // work. The cards themselves wait in their own memo above.
  const waitingForAnswer = () => props.status === "waiting";
  const failed = () => props.status === "failed";
  const approvalWaiting = () =>
    approvalCards().some((approval) => approval.decided !== true && approval.decided !== false);
  const credentialWaiting = () =>
    props.credentials.some((request) => !request.saved && !request.declined && !request.expired);
  const questionWaiting = () =>
    Object.values(props.questions).some(
      (question) => !question.decision && !question.expired && !question.closed,
    );
  const myQuestionWaiting = () =>
    Object.values(props.questions).some(
      (question) =>
        question.acting === props.account.id &&
        !question.decision &&
        !question.expired &&
        !question.closed,
    );
  // The wait the header names. An approval it holds comes first; a credential
  // request the page has not read yet still reads as the approval wait the
  // header has always named.
  const waitingLabel = () =>
    waitingForAnswer() && questionWaiting()
      ? t("chat.waiting.question")
      : props.group
        ? props.groupWaitingOn === props.account.id
          ? t("group.waiting.you")
          : props.groupWaitingOn
            ? t("group.waiting.other", { name: userNameOf(props.groupWaitingOn) })
            : t("group.waiting.another")
        : waitingForAnswer() && !approvalWaiting() && credentialWaiting()
          ? t("chat.waiting.credential")
          : t("chat.waiting");

  // What the composer says while the Run works or waits: a screen wait names the
  // screen, and every other send redirects the Run instead of joining a queue.
  const redirectReason = () => {
    if (myQuestionWaiting()) return t("chat.composer.question", { name: title() });
    if (waitingReason() === "control") return t("chat.composer.control", { name: title() });
    if (waitingReason() === "takeover") return t("chat.composer.takeover", { name: title() });
    return t("chat.composer.redirect", { name: title() });
  };
  // The field's hint is visually hidden, so the field names it: a stable id per
  // mounted ChatView keeps the two tied together across a read.
  const hintId = createUniqueId();
  const mentionId = createUniqueId();
  const [mentionActive, setMentionActive] = createSignal(0);

  function endedApproval(approval: GroupApproval) {
    const bot = botOf(approval.bot);
    if (isAudienceApproval(approval)) {
      return (
        <GroupApprovalCard
          approval={approval}
          botName={bot?.name ?? t("group.member")}
          botPicture={bot?.picture ?? undefined}
          waitingName={userNameOf(approval.waiting_on)}
        />
      );
    }
    return (
      <ApprovalCard
        approval={approval}
        botName={bot?.name ?? botName()}
        botPicture={bot?.picture ?? props.bot?.picture ?? undefined}
        group={!!props.group}
        pending={false}
        onDecide={props.onDecide}
      />
    );
  }

  function currentApproval(approval: Accessor<GroupApproval>) {
    const bot = () => botOf(approval().bot);
    return (
      <Show
        when={isAudienceApproval(approval()) ? (approval() as ApprovalAudienceView) : null}
        fallback={
          <ApprovalCard
            approval={approval() as Approval}
            botName={bot()?.name ?? botName()}
            botPicture={bot()?.picture ?? props.bot?.picture ?? undefined}
            canLasting={
              !props.group && (props.bot === null || props.bot.owner === props.account.id)
            }
            group={!!props.group}
            allowAllOffered={!props.group}
            pending={props.deciding === approval().approval}
            stack={waiting()}
            position={position()}
            onDecide={props.onDecide}
            onNavigate={show}
            onAllowAll={
              props.group
                ? undefined
                : () =>
                    props.onAllowAll(
                      waiting().filter((card): card is Approval => !isAudienceApproval(card)),
                    )
            }
          />
        }
      >
        {(card) => (
          <GroupApprovalCard
            approval={card()}
            botName={bot()?.name ?? t("group.member")}
            botPicture={bot()?.picture ?? undefined}
            waitingName={userNameOf(card().waiting_on)}
            position={position()}
            total={waiting().length}
            onNavigate={show}
          />
        )}
      </Show>
    );
  }

  return (
    <section
      class="chat"
      aria-label={
        props.group ? t("group.aria", { name: title() }) : t("chat.aria", { name: title() })
      }
    >
      <header class="chat__head">
        <button class="chat__back" type="button" onClick={props.onBack} aria-label={t("chat.back")}>
          <Icon name="chevron-left" size="sm" />
        </button>
        {/* The Bot's identity is one control: the picture, the name, and a
            quiet chevron open its details panel, so the header offers a single
            focus target instead of a picture and a name that lead to the same
            place. On a phone the same control is the reference's floating name
            pill; the wrapper generates no box above the narrow breakpoint. */}
        <div class="chat__identity">
          <Show
            when={props.group}
            fallback={
              <Show
                when={props.bot}
                fallback={
                  <>
                    <BotAvatar name={title()} size="sm" />
                    <div class="chat__titles">
                      <h1>{title()}</h1>
                    </div>
                  </>
                }
              >
                {(bot) => (
                  <div class="chat__titles">
                    <h1>
                      <button
                        class="chat__name"
                        type="button"
                        aria-label={t("chat.openBot", { name: title() })}
                        onClick={props.onBot}
                      >
                        <span class="chat__avatar">
                          <BotAvatar
                            name={title()}
                            size="sm"
                            shape={bot().picture?.shape}
                            colour={bot().picture?.colour}
                            value={bot().picture?.value ?? undefined}
                          />
                        </span>
                        <span class="chat__name-text">{title()}</span>
                        <Icon name="chevron-right" size="sm" class="chat__name-chev" />
                      </button>
                    </h1>
                  </div>
                )}
              </Show>
            }
          >
            {(group) => (
              <div class="chat__titles">
                <h1>
                  <button
                    class="chat__name chat__name--group"
                    type="button"
                    aria-label={t("group.members.open", { name: group().name })}
                    onClick={() => setMembersOpen(true)}
                  >
                    <MemberPictures
                      group={group()}
                      bots={props.bots ?? []}
                      users={props.users}
                      size="sm"
                    />
                    <span class="chat__name-text">{group().name}</span>
                    <Icon name="users" size="sm" class="chat__name-chev" />
                  </button>
                </h1>
              </div>
            )}
          </Show>
        </div>
        <Show when={props.group}>
          {(group) => (
            <button
              class={`chat__group-mute${groupNotifications.muted() ? " is-muted" : ""}`}
              type="button"
              aria-label={
                groupNotifications.muted()
                  ? t("notify.group.unmute", { name: group().name })
                  : t("notify.group.mute", { name: group().name })
              }
              title={
                groupNotifications.muted()
                  ? t("notify.group.unmute", { name: group().name })
                  : t("notify.group.mute", { name: group().name })
              }
              aria-pressed={groupNotifications.muted() ? "true" : "false"}
              disabled={groupNotifications.busy()}
              onClick={() => void groupNotifications.toggle()}
            >
              <Icon name="bell" size="sm" />
            </button>
          )}
        </Show>
        <Show when={props.group}>
          {(group) => (
            <button
              class={`chat__group-action${group().owner === props.account.id ? " chat__group-action--danger" : ""}`}
              type="button"
              aria-label={
                group().owner === props.account.id
                  ? t("group.delete.aria", { name: group().name })
                  : t("group.leave.aria", { name: group().name })
              }
              title={
                group().owner === props.account.id
                  ? t("group.delete.action")
                  : t("group.leave.action")
              }
              onClick={() =>
                setGroupAction(group().owner === props.account.id ? "delete" : "leave")
              }
            >
              <Icon name={group().owner === props.account.id ? "x" : "arrow-right"} size="sm" />
              <span class="chat__group-action-long">
                {group().owner === props.account.id
                  ? t("group.delete.action")
                  : t("group.leave.action")}
              </span>
            </button>
          )}
        </Show>
        <Show when={waitingForAnswer()}>
          <button
            class="chat__attention"
            type="button"
            aria-label={attention().long}
            title={attention().long}
            onClick={jumpToWait}
          >
            <Icon name="alert" size="sm" />
            <span class="chat__attention-long">{attention().long}</span>
            <span class="chat__attention-short">{attention().short}</span>
          </button>
        </Show>
        <Show when={props.bot && props.computer?.screen === true}>
          <button
            class={props.screenOpen ? "chat__screen chat__screen--open" : "chat__screen"}
            type="button"
            onClick={props.onScreenToggle}
            aria-label={props.screenOpen ? t("chat.screen.hide") : t("chat.screen")}
            title={props.screenOpen ? t("chat.screen.hide") : t("chat.screen")}
          >
            <Icon name="monitor" size="sm" />
            <span class="chat__screen-long">{t("chat.screen")}</span>
          </button>
        </Show>
        <Show when={props.busy && !waitingForAnswer() && !failed()}>
          <span
            class="chat__state"
            role="status"
            aria-label={t("chat.working")}
            title={t("chat.working")}
          >
            <Icon name="clock" size="sm" />
            <span class="chat__state-long">{t("chat.working")}</span>
          </span>
        </Show>
        <Show when={props.canStop}>
          <button
            class="chat__stop"
            type="button"
            aria-label={t("chat.stop.aria", { name: title() })}
            title={t("chat.stop")}
            disabled={props.stopping}
            onClick={props.onStop}
          >
            <Show when={props.stopping} fallback={<Icon name="stop" size="sm" />}>
              <Icon name="clock" size="sm" />
            </Show>
            <span class="chat__stop-label">
              {props.stopping ? t("chat.stopping") : t("chat.stop")}
            </span>
          </button>
        </Show>
        <Show when={failed()}>
          <span
            class="chat__state chat__state--failed"
            role="status"
            aria-label={t("chat.failed")}
            title={t("chat.failed")}
          >
            <Icon name="alert" size="sm" />
            <span class="chat__state-long">{t("chat.failed")}</span>
          </span>
        </Show>
      </header>

      <Show when={props.error || groupNotifications.errorText()}>
        <div class="banner banner--error banner--inchat" role="alert">
          <Icon name="alert" size="sm" />
          {props.error ?? groupNotifications.errorText()}
        </div>
      </Show>

      <Show when={props.screenOpen && props.bot}>
        {(bot) => (
          <Show
            when={screenPanelFailed()}
            fallback={
              <Show
                when={screenPanel()}
                fallback={
                  <section class="screen" aria-label={t("screen.aria")}>
                    <header class="screen__head">
                      <h2 class="screen__title">{t("screen.title")}</h2>
                      <button
                        class="screen__close"
                        type="button"
                        onClick={props.onScreenToggle}
                        aria-label={t("screen.close")}
                      >
                        <Icon name="x" size="sm" />
                      </button>
                    </header>
                    <p class="screen__note" role="status">
                      {t("screen.note.starting")}
                    </p>
                  </section>
                }
              >
                {(Panel) => {
                  const PanelView = Panel();
                  return (
                    <PanelView
                      bot={bot().id}
                      onClose={props.onScreenToggle}
                      claim={props.claim}
                      onClaimed={props.onClaimed}
                    />
                  );
                }}
              </Show>
            }
          >
            <section class="screen" aria-label={t("screen.aria")}>
              <header class="screen__head">
                <h2 class="screen__title">{t("screen.title")}</h2>
                <button
                  class="screen__close"
                  type="button"
                  onClick={props.onScreenToggle}
                  aria-label={t("screen.close")}
                >
                  <Icon name="x" size="sm" />
                </button>
              </header>
              <p class="screen__note" role="alert">
                {t("screen.note.failed")}
                <a class="screen__retry" href="/">
                  {t("screen.retry")}
                </a>
              </p>
            </section>
          </Show>
        )}
      </Show>

      <div class="chat__stream" ref={stream}>
        <Show
          // A retired Card's hidden row is still a row: the stream stays while
          // the app answers the host's teardown request.
          when={
            rows().length > 0 ||
            approvalCards().length > 0 ||
            props.credentials.length > 0 ||
            takeover() !== null
          }
          fallback={
            <div class="chat__empty">
              <Show
                when={props.group}
                fallback={
                  <Show when={props.bot}>
                    {(bot) => (
                      <div class="chat__empty-avatar">
                        <BotAvatar
                          name={bot().name}
                          size="lg"
                          shape={bot().picture?.shape}
                          colour={bot().picture?.colour}
                          value={bot().picture?.value ?? undefined}
                        />
                      </div>
                    )}
                  </Show>
                }
              >
                {(group) => (
                  <div class="chat__empty-avatar">
                    <MemberPictures group={group()} bots={props.bots ?? []} users={props.users} />
                  </div>
                )}
              </Show>
              <h2>
                {props.group
                  ? t("group.empty.conversation", { name: props.group.name })
                  : props.bot
                    ? t("chat.new.title", { name: props.bot.name })
                    : t("chat.opening")}
              </h2>
              <Show when={!props.group}>
                <div class="chips">
                  <For each={suggestions}>
                    {(suggestion) => {
                      const text = () => t(suggestion);
                      return (
                        <button
                          class="chip chip--button"
                          type="button"
                          onClick={() => props.onEdit(text())}
                        >
                          {text()}
                        </button>
                      );
                    }}
                  </For>
                </div>
              </Show>
            </div>
          }
        >
          <For each={rows()}>
            {(row, index) => {
              const message = row.message;
              const previous = () => rows()[index() - 1]?.message;
              const newDay = () => {
                const before = previous();
                if (!before) return true;
                return dayLabel(before.at, locale()) !== dayLabel(message.at, locale());
              };
              // A time group opens a span of Messages under one centred time.
              // The day's first Message opens the day and its first group; a
              // lull since the last Message opens another, so a long
              // conversation reads as a few spans, not one endless run.
              const newGroup = () => {
                const before = previous();
                if (!before || newDay()) return true;
                const from = Date.parse(before.at);
                const to = Date.parse(message.at);
                if (!Number.isFinite(from) || !Number.isFinite(to)) return false;
                return to - from >= TIME_GROUP_GAP_MS;
              };
              const isBot = () => message.author.kind === "bot";
              const isOwnUser = () =>
                message.author.kind === "user" && message.author.id === props.account.id;
              const author = () => authorName(message);
              const handoffSource = () =>
                message.handoff
                  ? botNameOf(
                      message.handoff.path[message.handoff.path.length - 2] ?? message.author.id,
                    )
                  : "";
              const handoffTarget = () =>
                message.handoff
                  ? botNameOf(message.handoff.path[message.handoff.path.length - 1] ?? "")
                  : "";
              const handoffPath = () => message.handoff?.path.map(botNameOf).join(" / ") ?? "";
              // A run of turns by one author keeps one acting mark on the turn
              // that starts it; the day's first turn starts a run too.
              const startsRun = () => {
                const before = previous();
                if (!before) return true;
                return (
                  before.author.kind !== message.author.kind ||
                  before.author.id !== message.author.id ||
                  newDay()
                );
              };
              // The row is kept attached, in its place, while its app answers
              // the teardown request; it is only hidden, never moved, because a
              // moved iframe resets the document the app is running in. A view
              // the page is retiring hides and closes every app row the same
              // way: the page keeps the frame alive until the app answers.
              const hidden = () => props.retiring === true || retiring(row);
              // The reference spaces turns by who wrote them: a change of
              // author opens a beat, and consecutive turns by one author sit
              // close. The stylesheet spends those two margins.
              const rowClass = () => {
                const parts = [
                  "chat-row",
                  isBot() || !isOwnUser() ? "chat-row--bot" : "chat-row--user",
                ];
                if (props.group && startsRun()) parts.push("chat-row--author-change");
                if (hidden()) parts.push("chat-row--closing");
                return parts.join(" ");
              };
              return (
                <div class={rowClass()} aria-hidden={hidden() ? "true" : undefined}>
                  <Show when={newDay()}>
                    <div class="chat__day">
                      <time datetime={message.at}>
                        {dayLabel(message.at, locale())}
                        {" · "}
                        {timeOfDay(message.at)}
                      </time>
                    </div>
                  </Show>
                  <Show when={!newDay() && newGroup()}>
                    <div class="chat__time">
                      <time datetime={message.at}>{timeOfDay(message.at)}</time>
                    </div>
                  </Show>
                  <article
                    class={`chat__turn ${isBot() || !isOwnUser() ? "chat__turn--bot" : "chat__turn--user"}`}
                    data-message={message.id}
                    tabindex={-1}
                  >
                    <span class="chat__author-sr">{author()}</span>
                    <Show when={props.group}>
                      <span class="chat__author-line">
                        <Show when={isBot()}>
                          <BotAvatar
                            name={author()}
                            shape={botOf(message.author.id)?.picture?.shape}
                            colour={botOf(message.author.id)?.picture?.colour}
                            value={botOf(message.author.id)?.picture?.value ?? undefined}
                            size="sm"
                          />
                        </Show>
                        <span class="chat__author" aria-hidden="true">
                          {author()}
                        </span>
                      </span>
                    </Show>
                    <Show when={props.group ? message.handoff : null}>
                      {(handoff) => (
                        <span class="chat__handoff" role="note">
                          <span class="chat__handoff-main">
                            <Icon name="arrow-right" size="sm" />
                            <span>
                              {t("group.handoff", {
                                source: handoffSource(),
                                target: handoffTarget(),
                                hop: handoff().hop,
                              })}
                            </span>
                          </span>
                          <span class="chat__handoff-path">
                            {t("group.handoff.chain", { path: handoffPath() })}
                          </span>
                        </span>
                      )}
                    </Show>
                    <div class="chat__body">
                      <Show when={message.text || message.file}>
                        <div
                          class={`chat__bubble ${isBot() || !isOwnUser() ? "chat__bubble--bot" : "chat__bubble--user"}`}
                        >
                          <Show when={message.text}>
                            <p class="chat__text">{message.text}</p>
                          </Show>
                          <Show when={message.file}>
                            {(id) => <FileCard id={id()} file={props.files[id()] ?? null} />}
                          </Show>
                        </div>
                      </Show>
                      {/* A Message shows its Card beside its text; neither is
                          nested in the other. */}
                      <Show when={message.card}>
                        {(card) => (
                          <Switch fallback={<CardPlaceholder kind={card().kind} />}>
                            <Match when={card().kind === "app"}>
                              <AppCard
                                card={card()}
                                file={cardFile(props.files, card().file)}
                                onSend={(text) => props.onSend(text, null)}
                                closing={hidden()}
                                onClosed={() => removeRow(row)}
                              />
                            </Match>
                            <Match when={card().kind === "page"}>
                              <PageCard
                                card={card()}
                                commands={props.commands}
                                pageEvents={props.pageEvents}
                                onOpen={showPage}
                              />
                            </Match>
                            <Match
                              when={card().kind === "question" ? (card().question ?? null) : null}
                            >
                              {(id) => {
                                const question = () =>
                                  props.questions[id()] ?? {
                                    question: id(),
                                    answer: null,
                                    message: message.id,
                                    run: message.run ?? "",
                                    chat: message.chat,
                                    bot: message.author.kind === "bot" ? message.author.id : "",
                                    acting: message.acting ?? "",
                                    step: 0,
                                    index: 0,
                                    call: "",
                                    input: (card().input ?? {
                                      text: message.text,
                                    }) as QuestionView["input"],
                                    decision: null,
                                    expired: false,
                                    expires_at: null,
                                    closed: false,
                                    seq: message.seq,
                                  };
                                return (
                                  <QuestionCard
                                    question={question()}
                                    text={message.text}
                                    botName={botOf(question().bot)?.name ?? botName()}
                                    botPicture={props.bot?.picture ?? undefined}
                                    viewer={props.account.id}
                                    actingName={userNameOf(question().acting)}
                                    pending={props.decidingQuestion === question().question}
                                    closed={question().closed === true}
                                    onDecide={props.onDecideQuestion}
                                  />
                                );
                              }}
                            </Match>
                          </Switch>
                        )}
                      </Show>
                    </div>
                    <Show when={isBot() && startsRun() && message.acting === props.account.id}>
                      <span class="chat__acting">{t("chat.acting")}</span>
                    </Show>
                    <Show when={props.group}>
                      <button
                        class="chat__reply"
                        type="button"
                        aria-label={t("group.reply.to", { name: author() })}
                        onClick={() => replyTo(message)}
                      >
                        {t("group.reply")}
                      </button>
                    </Show>
                  </article>
                  {/* The boundary the Chat's compaction left. The stream
                      still shows every Message above it, and choosing the
                      mark opens the summary that stands in for that span. */}
                  <Show when={message.compacted}>
                    <CompactionMarker summary={message.compacted_summary ?? null} />
                  </Show>
                </div>
              );
            }}
          </For>

          {/* The cards the User answered and the offers that ended keep their
              outcome in the stream, in the order they arrived. */}
          <For each={ended()}>{endedApproval}</For>

          <Show when={takeover()}>
            {(card) => (
              <TakeoverCard
                botName={botName()}
                botPicture={props.bot?.picture ?? undefined}
                text={card().text}
                accepted={card().accepted}
                pending={props.takeoverPending}
                onDecide={(takeControl) => props.onTakeover(card().run, takeControl)}
              />
            )}
          </Show>

          <For each={props.credentials}>
            {(request) => (
              <CredentialCard
                request={request}
                botName={botName()}
                botPicture={props.bot?.picture ?? undefined}
                pending={props.answering === request.request}
                onSave={props.onSaveCredential}
                onDecline={props.onDeclineCredential}
              />
            )}
          </For>

          {/* One waiting card at a time: the first that waits, with its place
              among the others and the way to them. */}
          <Show when={current()}>{currentApproval}</Show>

          <Show when={props.stopped}>
            {(stopped) => (
              <ActivityCard
                activity={stopped()}
                botName={botName()}
                botPicture={props.bot?.picture ?? undefined}
                files={props.files}
                failed={false}
                stopped={true}
                showBot={!!props.group}
              />
            )}
          </Show>

          <Show when={!props.group && props.activity}>
            {(activity) => (
              <ActivityCard
                activity={activity()}
                botName={botName()}
                botPicture={props.bot?.picture ?? undefined}
                files={props.files}
                failed={failed()}
                stopped={false}
                showBot={false}
              />
            )}
          </Show>
          <Show when={props.group}>
            <For each={props.activities ?? []}>
              {(activity) => {
                const bot = botOf(activity.bot ?? "");
                return (
                  <ActivityCard
                    activity={activity}
                    botName={bot?.name ?? botName()}
                    botPicture={bot?.picture ?? props.bot?.picture ?? undefined}
                    files={props.files}
                    failed={failed()}
                    stopped={false}
                    showBot={true}
                  />
                );
              }}
            </For>
          </Show>
        </Show>
      </div>

      <form class="composer" onSubmit={(event) => void send(event)}>
        <Show when={reply()}>
          {(message) => (
            <div class="composer__reply">
              <span>{t("group.reply.to", { name: authorName(message()) })}</span>
              <button
                class="attachment__remove"
                type="button"
                aria-label={t("group.reply.cancel")}
                onClick={() => setReply(null)}
              >
                <Icon name="x" size="sm" />
              </button>
            </div>
          )}
        </Show>
        <Show when={attachment()} keyed>
          {(file) => (
            <div class="attachment">
              <Icon name="file" size="sm" />
              <span class="attachment__name">{file.name}</span>
              <span class="attachment__size">{formatBytes(file.size)}</span>
              <button
                class="attachment__remove"
                type="button"
                aria-label={t("chat.attachment.remove", { name: file.name })}
                onClick={() => setAttachment(null)}
              >
                <Icon name="x" size="sm" />
              </button>
            </div>
          )}
        </Show>
        <Show when={queueLabel()}>
          <p class="composer__queue" role="status">
            {queueLabel()}
          </p>
        </Show>
        <Show when={!props.group && props.busy && !queueLabel()}>
          <p class="composer__redirect" role="status">
            {redirectReason()}
          </p>
        </Show>
        <div class="composer__pill">
          <button
            class="composer__attach"
            type="button"
            aria-label={t("chat.attach")}
            title={t("chat.attach")}
            disabled={(!props.bot && !props.group) || props.submitting}
            onClick={() => picker?.click()}
          >
            <Icon name="plus" size="sm" />
          </button>
          <Show when={props.group}>
            <button
              class="composer__mention"
              type="button"
              aria-label={t("group.mention.open")}
              title={t("group.mention.open")}
              aria-haspopup="listbox"
              aria-expanded={mentionOpen() ? "true" : "false"}
              aria-controls={mentionOpen() ? mentionId : undefined}
              disabled={props.submitting}
              onClick={() => {
                setMentionQuery("");
                setMentionActive(0);
                setMentionOpen(!mentionOpen());
                queueMicrotask(() => composer?.focus());
              }}
            >
              <Icon name="at" size="sm" />
            </button>
          </Show>
          {/* On a phone the field is the pill and the `+` floats beside it,
              as the reference draws them; the wide composer keeps one pill
              around both, so the wrapper generates no box there. */}
          <div class="composer__field">
            <textarea
              ref={composer}
              class="composer__input"
              name="message"
              rows={1}
              placeholder={
                props.group
                  ? t("group.composer.placeholder", { name: props.group.name })
                  : props.bot
                    ? t(props.mobile ? "chat.placeholder.ask" : "chat.placeholder", {
                        name: props.bot.name,
                      })
                    : t(props.mobile ? "chat.placeholder.ask.empty" : "chat.placeholder.empty")
              }
              value={props.draft}
              disabled={!props.bot && !props.group}
              aria-describedby={hintId}
              onInput={(event) => edit(event.currentTarget.value)}
              onKeyDown={onKeyDown}
            />
            {/* The hint is for assistive tech only: the pill shows the field
                and its two controls, as the reference does. */}
            <span class="composer__hint" id={hintId}>
              {t("chat.hint")}
            </span>
            <button
              class="btn btn--primary btn--icon-only composer__send"
              type="submit"
              aria-label={t("chat.send")}
              disabled={!canSend()}
            >
              <Icon name="arrow-up" size="sm" />
            </button>
          </div>
        </div>
        <Show when={props.group && mentionOpen()}>
          <div class="mention" id={mentionId} role="listbox" aria-label={t("group.mention.title")}>
            <Show
              when={mentionMatches().length > 0}
              fallback={<p class="mention__empty">{t("group.mention.empty")}</p>}
            >
              <For each={mentionMatches()}>
                {(member, index) => (
                  <button
                    id={`${mentionId}-${index()}`}
                    class="mention__row"
                    type="button"
                    role="option"
                    tabindex={-1}
                    aria-selected={mentionActive() === index() ? "true" : "false"}
                    onClick={() => chooseMention(member)}
                  >
                    <Show
                      when={member.kind === "bot" && botOf(member.id)}
                      keyed
                      fallback={<Avatar name={member.name} small />}
                    >
                      {(bot) => (
                        <BotAvatar
                          name={bot.name}
                          shape={bot.picture?.shape}
                          colour={bot.picture?.colour}
                          value={bot.picture?.value ?? undefined}
                        />
                      )}
                    </Show>
                    <span>{member.name}</span>
                  </button>
                )}
              </For>
            </Show>
            <button
              id={`${mentionId}-all`}
              class="mention__row mention__row--all"
              type="button"
              role="option"
              tabindex={-1}
              aria-selected={mentionActive() === mentionMatches().length ? "true" : "false"}
              onClick={chooseAllBots}
            >
              <Icon name="at" size="sm" />
              <span>{t("group.mention.all")}</span>
            </button>
          </div>
        </Show>
        <input
          ref={picker}
          type="file"
          hidden
          disabled={(!props.bot && !props.group) || props.submitting}
          onChange={pick}
        />
      </form>

      <Show
        when={props.group && groupAction() ? { group: props.group, action: groupAction()! } : null}
      >
        {(choice) => (
          <GroupActionDialog
            action={choice().action}
            groupName={choice().group.name}
            onConfirm={() =>
              props.onGroupAction?.(choice().action) ?? Promise.resolve(t("error.generic"))
            }
            onClose={() => setGroupAction(null)}
          />
        )}
      </Show>

      <Show when={props.group && membersOpen() ? props.group : null}>
        {(group) => (
          <GroupMembers
            account={props.account}
            group={group()}
            users={props.users}
            bots={props.bots ?? []}
            onChange={(member, add) => props.onChangeMember?.(member, add) ?? Promise.resolve(null)}
            onClose={() => setMembersOpen(false)}
          />
        )}
      </Show>

      {/* The Page viewer covers the Chat without unmounting it: closing returns
          to the same scroll, draft, and panels. */}
      <Show when={openPage()}>
        {(page) => (
          <PageViewer
            page={page()}
            commands={props.commands}
            account={props.account}
            users={props.users}
            pageEvents={props.pageEvents}
            onClose={closePage}
          />
        )}
      </Show>
    </section>
  );
}

// The boundary a Chat's compaction left. The mark starts closed and shows no
// summary; choosing it opens the summary the Model reads in place of the
// compacted span. A record that carries no summary keeps the plain mark: there
// is nothing to disclose, so the mark offers no control.
function CompactionMarker(props: { summary: string | null }) {
  const summary = () => props.summary ?? "";
  const [expanded, setExpanded] = createSignal(false);
  return (
    <div class="chat__compaction">
      <Show
        when={summary() !== ""}
        fallback={
          <p class="chat__compacted chat__compacted--static" role="note">
            <span>{t("chat.compacted")}</span>
          </p>
        }
      >
        <button
          class="chat__compacted"
          type="button"
          aria-expanded={expanded() ? "true" : "false"}
          onClick={() => setExpanded((open) => !open)}
        >
          <span>{t("chat.compacted")}</span>
          <Icon name="chevron-down" size="sm" class="chat__compacted-chev" />
        </button>
      </Show>
      <Show when={expanded() && summary() !== ""}>
        <p class="chat__compacted-summary">{summary()}</p>
      </Show>
    </div>
  );
}
