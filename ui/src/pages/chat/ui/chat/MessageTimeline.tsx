import type { JSX } from "@solidjs/web";
import type { Accessor, Setter } from "solid-js";
import {
  createEffect,
  createMemo,
  createSignal,
  For,
  Loading,
  lazy,
  onCleanup,
  Show,
  untrack,
} from "solid-js";
import type { BotAvatarChatCue } from "@/entities/bot";
import { canReadRun } from "@/pages/chat/model/runAccess";
import { approvalNeedsMe, backgroundWorkTone } from "@/pages/chat/model/workStop";
import type {
  AccountCreditSummary,
  Approval,
  ApprovalAudienceView,
  Bot,
  BotPicture,
  BotTemplateStatusResult,
  Card,
  GroupApproval,
  Message,
  QuestionView,
  RunActivity,
  TaskStatusHydration,
  TaskView,
  ThreadSummary,
} from "@/shared/api";
import { localSpacePage } from "@/shared/desktop";
import { locale, t } from "@/shared/i18n";
import {
  createFoldController,
  type FoldController,
  isAudienceApproval,
  type MessageDocumentGroup,
} from "@/shared/lib/chat";
import { isSoloOwnerGroup } from "@/shared/lib/domain";
import { isTransientRunFailure, localizedFailureCopy } from "@/shared/lib/errors";
import {
  type AudioPlaybackController,
  attachLongPress,
  createMediaQuery,
  NARROW_QUERY,
} from "@/shared/lib/interaction";
import type { BotModelReadiness } from "@/shared/lib/models";
import { compareSeq } from "@/shared/lib/primitives";
import Button from "@/shared/ui/Button";
import {
  ApprovalCard,
  type ApprovalThreadSource,
  ControlRequestCard,
  CredentialDialog,
  GroupApprovalCard,
  requestComputerPermissionGuide,
} from "@/widgets/answer-cards";
import { appContextKey } from "../../model/appContext";
import {
  botTemplateCardReference,
  deriveBotTemplateCardState,
  latestDraftTemplateMessageId,
} from "../../model/botTemplate";
import type { ChatQuote } from "../../model/chatQuote";
import { computerCanControl, localComputerNeedsDirectAssistance } from "../../model/computer";
import { canPostGroup } from "../../model/groupAuthority";
import { messageFiles } from "../../model/messages";
import { deriveSkillSaveCards, type SkillSaveCardView } from "../../model/skillSave";
import {
  resolveApprovalThread,
  resolveApprovalThreadSource,
  type ThreadWaiting,
  waitingByThread,
} from "../../model/threadWaiting";
import ActivityCard, { WindowPreviewLightbox } from "../ActivityCard";

import { useChatView } from "./context";
import MessageCardSlot, { type TimelineCard } from "./MessageCardSlot";
import MessageRow from "./MessageRow";
import TimelineReturns from "./TimelineReturns";

// A fast read must not flash "Loading…". Only a read that is still pending
// after this delay earns the calm waiting state.
const LOADING_DELAY_MS = 300;

import TimelineEmptyState from "./TimelineEmptyState";

const ChatModelOnboarding = lazy(() => import("./ChatModelOnboarding"));

import {
  createDmInteraction,
  type DmInteractionController,
  HOLD_SCROLL_DISTANCE_PX,
} from "./dmInteraction";
import { repeatedTransientFailureAt } from "./failureConvergence";
import { groupDocumentMessages } from "./fileGroups";
import type { GroupAvatar } from "./GroupThreadRootBar";
import type { ChatIdentity } from "./identity";
import type { ChatViewProps } from "./props";
import QuoteSelection from "./QuoteSelection";
import {
  activityFailureCode,
  bubbleFailureCode,
  bubbleTransientRetryEligible,
  canRetryPreviousUserMessage,
  failedActivityCarriesErrorFor,
} from "./recoveryActions";
import { type ChatRow, startsTimeGroup } from "./rows";
import type { ChatStatusView } from "./status";
import {
  liveSuggestionsFrom,
  STATIC_SUGGESTION_KEYS,
  templateSuggestionsFrom,
} from "./suggestions";
import {
  ApprovalWaitJobline,
  BackgroundWorkJobline,
  JobStop,
  StopOnlyJobline,
  WaitJobline,
  WorkJobline,
  WorkStopAlert,
  waitingOnUser,
} from "./TimelineJoblines";
import type { MessageTimelineController } from "./useMessageTimeline";
import "./MessageTimeline.css";

export { MessageActions } from "./messageActions";

// The stream's own derived view state and callbacks. Shared Conversation,
// workspace, Group, and chrome state comes from the page-private Chat context;
// the stream receives only what is specific to this mounted stream instance.
export interface MessageTimelineView {
  activities?: RunActivity[];
  // The caller derives the empty Chat's onboarding so the header, composer,
  // and this stream read one state.
  emptyOnboarding?: { bot: Bot; readiness: Exclude<BotModelReadiness, "ready"> } | null;
  /* The phone Thread shows its plain-text root in the origin bar above the
     stream, so an empty reply list needs no empty-Chat placeholder. */
  hideEmpty?: boolean;
  thread?: string;
  /* Another member's main Run is running in this phone Thread and the reader
     cannot stop it; the live row shows a read-only Working cue. */
  otherMemberMainRunning?: boolean;
  modelReadiness?: BotModelReadiness;
  // The live conversation owns the composer: the single Chat's jobline keeps
  // Stop and opens Run details without repeating the Dock's state words.
  voiceActive?: boolean;
  // The composer's end control currently owns Stop, so the single Chat's
  // jobline keeps no second Stop control.
  composerStop?: boolean;
  // The page's shared picking, selection, and hint controller for the one-to-one
  // Chat and the Group main stream (the header renders the same state). A
  // standalone timeline creates one.
  messageInteraction?: DmInteractionController;
  // Whether the page has read the Space's Model list. Suggestions wait for
  // it: the empty Chat must not spend a Model call before it knows one exists.
  modelsLoaded?: boolean;
  // True while the Composer shows a blocked Model placeholder; the discovery
  // hint never replaces that explanation or consumes the lesson.
  holdHintBlocked?: boolean;
  justConnected?: boolean;
  // The reader's fold store, shared with a caller that locates a hidden row
  // (for example the Library return flow). The timeline creates one when the
  // caller does not provide it.
  fold?: FoldController;
  // The single Chat's playback registry, so inline audio registers there and
  // the header can pause a player that left the stream's view.
  playback?: AudioPlaybackController;
  // The Operator contact link a Space Owner or Admin may use for more credit.
  billingSupportUrl?: string | null;
  deploymentCredit?: AccountCreditSummary | null;
  connectionAvailable?: boolean;
  hasDeploymentModels?: boolean;
  deploymentModelBlocked?: boolean;
  quotaBannerShown?: boolean;
  privateOwnBot?: boolean;
  allowPersonalProviders?: boolean;
  personalModelDisabled?: boolean;
  canSwitchModel?: boolean;
  hideReply?: boolean;
  threadSummaries?: ThreadSummary[];
  tasks?: TaskView[];
  titles?: Record<string, string>;
  activeThread?: string | null;
  // Unread relevant Threads inside this Group, keyed by Thread root id.
  waitingThreadIds?: ReadonlySet<string>;
  // Snapshot of the read cursor when this Conversation or Thread opened.
  // Renders one "New since last visit" divider directly above the first
  // non-self Message newer than this cursor.
  unreadAfterSeq?: string | null;
  canTrackFromChat?: boolean;
  // Optional live Task Status hydration override for embedded Task Status Cards.
  taskStatusOf?: (message: Message) => TaskStatusHydration | null | undefined;
  /**
   * The verified coding-conversation action for one Message, when the host
   * found readable work related to it (its origin, or its Group topic).
   */
  codingAction?: (message: Message) => {
    ariaLabel: string;
    onSelect: () => void;
    title?: string;
    toolLabel?: string;
    status?: "running" | "ended";
    duration?: string;
  } | null;
  /** Running coding work in one Group topic, for the thread row's live mark. */
  codingThread?: (threadId: string) => { running: number; bot: string | null } | null;
  /** Waiting decisions keyed by Thread root, computed once by ChatView. */
  waitingByThread?: ReadonlyMap<string, ThreadWaiting>;
  /** Optional one-shot vermilion cue for an eligible empty Primary Bot hero. */
  emptyAvatarCue?: BotAvatarChatCue | null;
  // Called when the live work row disappears and the keyboard was left on
  // the removed control; returns focus to the composer without clearing it.
  onWorkRowDismissed?: () => void;
  // The A5 phone composer owns Stop in its own row; the ordinary working
  // jobline is folded away unless it carries extra content.
  a5Phone?: boolean;
}

// What this stream instance can do: send through its own path, open a Page or
// Thread, and edit the Tasks its rows name.
export interface MessageTimelineActions {
  onSend: ChatViewProps["session"]["onSend"];
  onOpenPage: (page: string) => void;
  onSuggest?: (text: string) => void;
  onPrompt?: (text: string) => void;
  onQuoteSelection?: (quote: ChatQuote) => void;
  onReply: (message: Message) => void;
  onOpenThread?: (
    thread: string,
    focus?: boolean,
    waitFocus?: { id: string; kind: "approval" },
  ) => void;
  onPromoteTask?: (root: Message) => void;
  onEditTask?: (task: TaskView, options?: { thenSetReady?: boolean }) => void;
  onTaskChanged?: () => void;
}

// The complete conversation stream's props: its row/scroll controller, the
// shared identity and status projections, and the stream-specific view and
// actions. Everything else is read from the Chat context.
export interface MessageTimelineProps {
  timeline: MessageTimelineController;
  identity: ChatIdentity;
  status: ChatStatusView;
  view: MessageTimelineView;
  actions: MessageTimelineActions;
  // Content pinned at the stream's leading edge, such as a phone Thread's
  // source block so it scrolls with the replies.
  leading?: () => JSX.Element;
  // The A5 phone dock renders the reading entries above the composer; desktop
  // keeps the in-flow row inside the timeline.
  inlineReturns?: boolean;
}

// What one rendered Message row reads from the stream around it. The row
// component owns its grouping, Card slot, bubble, actions, and Thread root
// row; the stream keeps the row list, the card placement, the scroll
// controller, and the shared projections.
export interface MessageRowStream {
  chat: ChatViewProps;
  identity: ChatIdentity;
  status: ChatStatusView;
  timeline: MessageTimelineController;
  visibleRows: Accessor<ChatRow[]>;
  rowPositions: Accessor<Map<string, number>>;
  firstUnreadMessageId: Accessor<string | null>;
  cardsBefore: (position: number) => TimelineCard[];
  summaries: Accessor<Map<string, ThreadSummary>>;
  waitingThreadMap: Accessor<ReadonlyMap<string, ThreadWaiting>>;
  threadSourceFor: (approval: GroupApproval) => ApprovalThreadSource | undefined;
  activityIndex: Accessor<Map<string, RunActivity>>;
  activities: Accessor<RunActivity[]>;
  heldAnchorId: Accessor<string | null>;
  anchoredHeld: Accessor<RunActivity | null>;
  expandedActivityRun: Accessor<string | null>;
  documentGroups: Accessor<{
    groups: MessageDocumentGroup[];
    byMessage: Map<string, MessageDocumentGroup[]>;
  }>;
  docContinuation: (messageId: string) => boolean;
  foldController: () => FoldController;
  skillSaveCards: Accessor<Map<string, SkillSaveCardView>>;
  groupStream: Accessor<boolean>;
  groupPhone: Accessor<boolean>;
  groupTouch: Accessor<boolean>;
  groupNarrow: Accessor<boolean>;
  threadTapSheet: () => boolean;
  compactActions: Accessor<boolean>;
  groupAvatar: (
    author: { kind: "user" | "bot"; id: string } | null | undefined,
  ) => GroupAvatar | null;
  groupMentionBots: (message: Message) => { name: string; picture?: BotPicture | null }[];
  groupMentionUsers: (message: Message) => { name: string }[];
  replyLabel: (count: number) => string;
  templateLinkStateFor: (message: Message) => {
    owned: boolean;
    link: BotTemplateStatusResult | undefined;
  };
  templateCardState: (
    message: Message,
    card: Card,
  ) => ReturnType<typeof deriveBotTemplateCardState> | { status: "draft"; action: "download" };
  activityRow: (
    activity: Accessor<RunActivity>,
    stopped?: boolean,
    jobline?: boolean,
  ) => JSX.Element;
  canAnswerQuestion: (question: QuestionView) => boolean;
  canPostCard: () => boolean;
  canSendCard: () => boolean;
  sendFromCard: (message: Message, text: string) => ReturnType<MessageTimelineActions["onSend"]>;
  cardConversation: (message: Message) => string;
  messageMenuAnchor: (bubble: HTMLElement) => HTMLElement;
  bubbleMenu: Accessor<{
    messageId: string;
    anchor: HTMLElement;
    point: { x: number; y: number } | null;
    sheet: boolean;
    mode?: "context" | "byline" | "continued" | "sheet";
    narrow?: boolean;
  } | null>;
  setBubbleMenu: Setter<{
    messageId: string;
    anchor: HTMLElement;
    point: { x: number; y: number } | null;
    sheet: boolean;
    mode?: "context" | "byline" | "continued" | "sheet";
    narrow?: boolean;
  } | null>;
  setOpenCredentialId: Setter<string | null>;
  setCredentialTrigger: (trigger: HTMLButtonElement | undefined) => void;
  retryingRun: Accessor<boolean>;
  setRetryingRun: Setter<boolean>;
  unavailable: () => boolean;
  singleChat: () => boolean;
  dm: DmInteractionController;
  dmNarrow: () => boolean;
  windowStart: (messageId: string) => boolean;
  preserveGroupAnchor: (messageId: string) => void;
  articleSheetOpeners: WeakMap<HTMLElement, (paragraph: Element | null) => boolean>;
}

// `useMessageTimeline.onScroll` keeps following while the foot gap is at most
// 24px. The Group end mark uses that same 24px band: it stays visible until
// the gap reaches 24px, and a reader a full 24px above the foot is not pulled
// back. A shorter move stays inside the band, so content growth still follows.
const GROUP_FOOT_TOLERANCE = 24;

// The complete conversation stream: Message identity and grouping, inline
// Cards, waiting and ended approvals, takeover and credential requests, and Run
// activity. It owns no page state; the timeline controller owns the row and
// scroll bookkeeping shared with the header and composer.

export default function MessageTimeline(props: MessageTimelineProps) {
  const chat = useChatView();
  const compactActions = createMediaQuery(`${NARROW_QUERY}, (hover: none), (pointer: coarse)`);
  const privateChat = () => !chat.team.group();
  const dm = untrack(() => props.view.messageInteraction) ?? createDmInteraction();
  const unavailable = () => chat.team.chat()?.bot_usable === false;
  const canPostCard = () =>
    !unavailable() &&
    (chat.team.group()
      ? canPostGroup(chat.team.group(), chat.workspace.account())
      : Boolean(chat.team.bot()));
  const canSendCard = () =>
    canPostCard() &&
    (chat.team.group() != null ||
      ((props.view.modelsLoaded ?? true) &&
        (props.view.modelReadiness === undefined ||
          props.view.modelReadiness === "ready" ||
          (props.view.modelReadiness === "model_unavailable" &&
            props.view.canSwitchModel === true))));
  function sendFromCard(message: Message, text: string) {
    return props.actions.onSend(
      text,
      [],
      chat.team.group() && props.actions.onOpenThread
        ? { replyTo: message.id, thread: message.thread_id ?? message.id }
        : undefined,
    );
  }
  const sharedBotOwnerName = createMemo(() => {
    const owner = chat.team.bot()?.owner;
    if (!owner || owner === chat.workspace.account().id) return "";
    return (
      chat.workspace
        .users()
        .find((known) => known.id === owner)
        ?.display_name?.trim() ?? ""
    );
  });
  const [retryingRun, setRetryingRun] = createSignal(false);
  // The newest draft Bot template Card in the stream is the active one; every
  // earlier draft Card in the same Chat reads as Replaced. Import Cards never
  // take part in that rule. The derivation lives here because a Card's state is
  // a projection of the Messages the reader can see, not a field the record
  // rewrites when a newer draft arrives.
  const latestDraftTemplateMessage = createMemo(() =>
    latestDraftTemplateMessageId(
      props.timeline.rows().map((row) => ({ id: row.message.id, card: row.message.card })),
    ),
  );
  // The stream's Skill save Cards read together: each draft's newest Card is
  // its state, a pending Card that a terminal Card settled freezes where the
  // reader acted on it, and the later terminal Card stays hidden. The same
  // derivation lets an older pending Card read as replaced when a newer draft
  // under the same name superseded it.
  const skillSaveCards = createMemo<Map<string, SkillSaveCardView>>(() =>
    deriveSkillSaveCards(
      props.timeline.rows().map((row) => ({ id: row.message.id, card: row.message.card })),
    ),
  );
  // A terminal Skill save Card that settles an earlier pending Card draws
  // nothing of its own: filtering the row keeps its empty Message row and time
  // marks out of the stream while the pending Card freezes in place.
  // A `task_list` Card whose every entry was pruned draws nothing; drop its
  // bare row too, unless the Message still carries other visible content.
  const hiddenBareTaskList = (message: Message): boolean => {
    if (message.card?.kind !== "task_list") return false;
    const resolved = props.view.taskStatusOf?.(message) ?? message.task_status;
    if (resolved?.hidden !== true) return false;
    if (message.text.trim() !== "" || messageFiles(message).length > 0 || message.handoff) {
      return false;
    }
    if (
      message.author.kind === "bot" &&
      chat.team.onCreatedBot &&
      (message.run_summary?.created_bots ?? []).some(
        (result) => props.identity.botOf(result.bot) !== undefined,
      )
    ) {
      return false;
    }
    if ((props.view.threadSummaries ?? []).some((summary) => summary.thread.id === message.id)) {
      return false;
    }
    const isRoot = !message.thread_id || message.thread_id === message.id;
    if (
      chat.team.group() &&
      isRoot &&
      (props.view.tasks ?? []).some((task) => task.root_message === message.id)
    ) {
      return false;
    }
    return true;
  };
  const visibleRows = createMemo(() => {
    const views = skillSaveCards();
    return props.timeline.rows().filter((row) => {
      const message = row.message;
      return views.get(message.id)?.hidden !== true && !hiddenBareTaskList(message);
    });
  });
  // The original stream position of each row, since the visible list drops a
  // hidden Skill save row while approval Cards still place by the full stream.
  const rowPositions = createMemo(() => {
    const positions = new Map<string, number>();
    props.timeline.rows().forEach((row, index) => {
      positions.set(row.message.id, index);
    });
    return positions;
  });
  // First non-self Message newer than the visit's initial read cursor, used to
  // place one calm "New since last visit" continuity divider in the stream.
  const firstUnreadMessageId = createMemo<string | null>(() => {
    const after = props.view.unreadAfterSeq;
    if (!after) return null;
    for (const row of visibleRows()) {
      const msg = row.message;
      if (msg.seq === "optimistic") continue;
      if (msg.author.kind === "user" && msg.author.id === chat.workspace.account().id) continue;
      if (compareSeq(msg.seq, after) > 0) return msg.id;
    }
    return null;
  });
  // A draft Card's public-link state reads the one shared status map the shell
  // owns. Only the Bot's owner on a deployment that serves public links sees a
  // link; every other Card keeps its PR1 offline download.
  function templateLinkStateFor(message: Message): {
    owned: boolean;
    link: BotTemplateStatusResult | undefined;
  } {
    if (chat.workspace.publicPagesEnabled() !== true || message.author.kind !== "bot") {
      return { owned: false, link: undefined };
    }
    const botId = message.author.id;
    const bot =
      chat.team.bots()?.find((known) => known.id === botId) ??
      (chat.team.bot()?.id === botId ? chat.team.bot() : undefined);
    const owned = bot != null && bot.owner === chat.workspace.account().id && bot.primary !== true;
    return { owned, link: owned ? chat.workspace.templateLinkOf?.(botId) : undefined };
  }

  function templateCardState(message: Message, card: Card) {
    const reference = botTemplateCardReference(card);
    if (reference === null) return { status: "draft" as const, action: "download" as const };
    const { owned, link } = templateLinkStateFor(message);
    return deriveBotTemplateCardState({
      reference,
      latest: latestDraftTemplateMessage() === message.id,
      publicPagesEnabled: chat.workspace.publicPagesEnabled() === true,
      owned,
      link,
      messageAt: message.at,
    });
  }
  // Three starting prompts open the empty Chat at once. The static copy
  // renders immediately; a Model's three suggestions replace it in place
  // when they arrive, unless the reader has already started drafting.
  const [liveSuggestions, setLiveSuggestions] = createSignal<string[] | null>(null);
  let draftTouched = false;
  let suggestionsRequest = 0;
  let suggestionsBox: HTMLDivElement | undefined;
  let focusedSuggestion: number | null = null;
  // Remember which suggestion button held focus before the list is replaced,
  // so a dynamic replacement never drops focus to document.body.
  const rememberSuggestionFocus = () => {
    const active = typeof document === "undefined" ? null : document.activeElement;
    if (!suggestionsBox || !active || !(active instanceof HTMLElement)) {
      focusedSuggestion = null;
      return;
    }
    if (!suggestionsBox.contains(active)) {
      focusedSuggestion = null;
      return;
    }
    const buttons = Array.from(suggestionsBox.querySelectorAll("button"));
    const index = buttons.indexOf(active as HTMLButtonElement);
    focusedSuggestion = index >= 0 ? index : null;
  };
  const restoreSuggestionFocus = () => {
    const index = focusedSuggestion;
    if (index === null) return;
    queueMicrotask(() => {
      if (!suggestionsBox) return;
      const buttons = Array.from(suggestionsBox.querySelectorAll("button"));
      if (buttons.length === 0) return;
      if (suggestionsBox.contains(document.activeElement)) return;
      const target = buttons[Math.min(index, buttons.length - 1)];
      if (target && typeof target.focus === "function") {
        target.focus({ preventScroll: true });
      }
    });
  };
  onCleanup(() => {
    suggestionsRequest += 1;
  });
  createEffect(
    () => chat.session.draft() !== "",
    (hasDraft) => {
      if (hasDraft) draftTouched = true;
    },
  );
  // An imported Bot's own starter prompts are local Bot data: they need no
  // Model, no Model list, and no command, and they show at once in an empty
  // Chat whose draft is untouched. A Bot without starter prompts keeps the
  // static fallback and the Model's suggestions path.
  const localSuggestions = () => templateSuggestionsFrom(chat.team.bot()?.starter_prompts);
  // The effect's source is one stable primitive string, so a Bot or Chat
  // reference refresh or a WS reconnect with the same answer never re-runs
  // the body: the live suggestions stay put, the draft is untouched, and no
  // second Model call leaves.
  const suggestionKey = () => {
    const botId = chat.team.bot()?.id ?? "";
    const conversation = chat.session.conversationId() ?? "";
    const language = locale();
    // Reading the hello revision makes the effect re-evaluate once the
    // connection greets; the capability answer then waits for a Space at
    // protocol 40.
    chat.workspace.commands.connectionRevision?.();
    const compatible = chat.workspace.commands.supportsChatSuggestions?.() ?? true;
    const modelReady =
      props.view.modelReadiness === undefined || props.view.modelReadiness === "ready";
    const modelsLoaded = props.view.modelsLoaded ?? true;
    const template = localSuggestions() !== null;
    const blocked =
      chat.team.group() != null ||
      unavailable() ||
      !modelReady ||
      !modelsLoaded ||
      !compatible ||
      untrack(() => !props.actions.onSuggest);
    const empty =
      chat.session.conversationLoaded() && untrack(() => chat.session.messages().length === 0);
    return `${botId}|${conversation}|${language}|${blocked ? "1" : "0"}|${empty ? "1" : "0"}|${
      template ? "1" : "0"
    }`;
  };
  const suggestionKeyMemo = createMemo(suggestionKey);
  createEffect(suggestionKeyMemo, (key) => {
    const [
      botId = "",
      conversation = "",
      language = "en",
      blockedFlag = "0",
      emptyFlag = "0",
      templateFlag = "0",
    ] = key.split("|");
    const blocked = blockedFlag === "1";
    const empty = emptyFlag === "1";
    const template = templateFlag === "1";
    // Reading the draft untracked keeps typing from cancelling or restarting
    // an in-flight request; the response itself decides whether to apply.
    draftTouched = untrack(() => chat.session.draft() !== "");
    const request = ++suggestionsRequest;
    rememberSuggestionFocus();
    setLiveSuggestions(null);
    restoreSuggestionFocus();
    // Sweeping the old live answer is enough for a template Bot: its own
    // starter prompts are already at hand and no Model call may leave.
    if (template) return;
    // An empty Chat that already holds a draft, or a Model list that is not
    // loaded yet, would spend a Model call nobody can see: skip it.
    if (!botId || !conversation || blocked || !empty || untrack(() => chat.session.draft() !== ""))
      return;
    const requested = language.startsWith("zh") ? "zh" : "en";
    void chat.workspace.commands
      .command("chat_suggestions", { bot: botId, locale: requested })
      .then((answer) => {
        if (
          request !== suggestionsRequest ||
          draftTouched ||
          chat.session.draft() !== "" ||
          chat.session.messages().length > 0
        ) {
          return;
        }
        const suggestions = liveSuggestionsFrom(answer);
        if (suggestions !== null) {
          rememberSuggestionFocus();
          setLiveSuggestions(suggestions);
          restoreSuggestionFocus();
        }
      })
      .catch(() => {
        // The command arrived with protocol 40, so an older Space refuses
        // this client's hello before any request leaves; any other refusal
        // or timeout keeps the static copy silently. The reader is never
        // interrupted.
      });
  });
  const staticSuggestions = () => STATIC_SUGGESTION_KEYS.map((key) => t(key));
  const suggestionsLive = () => localSuggestions() !== null || liveSuggestions() !== null;
  const shownSuggestions = () => localSuggestions() ?? liveSuggestions() ?? staticSuggestions();
  const canControl = () =>
    computerCanControl(
      chat.session.computer(),
      chat.team.bot(),
      chat.workspace.account().id,
      chat.session.localComputerId(),
    );
  const localAssistance = () =>
    localComputerNeedsDirectAssistance(
      chat.session.computer(),
      chat.team.bot(),
      chat.workspace.account().id,
      chat.session.localComputerId(),
      localSpacePage(),
      props.status.controlRequest()?.accepted === true,
    );
  // The Chat's Home Computer is this machine. The unpaired Local Space record
  // has no shell id yet, so its `space` flag identifies it.
  const thisComputerId = () => {
    const computer = chat.session.computer();
    if (
      computer?.kind !== "local" ||
      !localSpacePage() ||
      !(
        (chat.session.localComputerId() != null &&
          computer.id === chat.session.localComputerId()) ||
        computer.space === true
      )
    ) {
      return null;
    }
    return computer.id;
  };
  const thisComputerOffline = () =>
    thisComputerId() !== null && chat.session.computer()?.online === false;
  // A private Group whose only human member is the reader shares a Chat's
  // trust: the Bot's owner may make a lasting answer there.
  const soloGroup = () => {
    const group = chat.team.group();
    return group != null && isSoloOwnerGroup(group, chat.workspace.account().id);
  };
  // The owner of the target Computer may answer its first-use card with
  // "allow all my Bots", even when the conversation is shared.
  const machineOwnerFirstUse = (card: Approval) =>
    (card.reason === "first_use_local" ||
      card.reason === "app_access" ||
      card.reason === "app_foreground") &&
    (chat.session.computers() ?? []).some(
      (computer) => computer.id === card.computer && computer.owner === chat.workspace.account().id,
    );
  const summaries = createMemo(
    () =>
      new Map((props.view.threadSummaries ?? []).map((summary) => [summary.thread.id, summary])),
  );
  // Each Group topic whose decision waits on this reader, keyed by root id.
  // ChatView computes one map for the stream and the Threads workbench.
  const waitingThreadMap = createMemo(
    () =>
      props.view.waitingByThread ??
      waitingByThread({
        group: chat.team.group(),
        messages: chat.session.messages(),
        entries: chat.workspace.attentionEntries() ?? [],
        summaries: props.view.threadSummaries,
      }),
  );
  // Only the Group's main Stream carries the outside-avatar reading layout.
  // A Thread keeps the timeline it already owns, and a one-to-one Chat keeps
  // its header identity and aligned bubbles.
  const groupStream = createMemo(() => chat.team.group() != null && !props.view.thread);
  // The Group main stream stays quiet: process and stop belong to the Thread
  // the reader opens from a root row. Threads and one-to-one Chats keep their
  // live strip and Activity cards.
  const quietGroupStream = () => groupStream();
  // The Thread attribution a Group main-stream card carries, when the reader
  // can open that Thread: only the Group stream with a loaded Thread id shows
  // it, so a one-to-one Chat, a Thread, and a Board draw nothing.
  const approvalThreadOrigin = (approval: GroupApproval) => {
    const group = chat.team.group();
    if (!group || !groupStream() || !props.actions.onOpenThread) return null;
    return resolveApprovalThreadSource(approval, {
      group,
      runThreadOf: chat.session.runThreadOf,
      activities: chat.session.activities() ?? props.view.activities ?? [],
      tasks: props.view.tasks,
      summaries: props.view.threadSummaries,
      messages: chat.session.messages(),
    });
  };
  const approvalThreadSource = (approval: GroupApproval): ApprovalThreadSource | undefined => {
    const origin = approvalThreadOrigin(approval);
    const onOpenThread = props.actions.onOpenThread;
    if (!origin || !onOpenThread) return undefined;
    return {
      title: origin.title,
      onOpen: () => onOpenThread(origin.thread, false, { id: approval.approval, kind: "approval" }),
    };
  };
  // Bulk-allow is withheld in the Group main stream when the waiting stack
  // cannot be proven to belong to one Thread. A card with no resolvable
  // Thread counts as unproven, so a cross-Thread batch is never one click.
  const waitingThreadsMatch = createMemo(() => {
    const group = chat.team.group();
    if (!group || !groupStream()) return true;
    const waiting = props.status.waiting();
    if (waiting.length <= 1) return true;
    let shared: string | null = null;
    for (const card of waiting) {
      const thread = resolveApprovalThread(card, {
        group,
        runThreadOf: chat.session.runThreadOf,
        activities: chat.session.activities() ?? props.view.activities ?? [],
        summaries: props.view.threadSummaries,
      });
      if (thread === null) return false;
      if (shared === null) shared = thread;
      else if (shared !== thread) return false;
    }
    return true;
  });
  // The v7 phone composition (<=900px) changes only the Group stream's
  // geometry; the wide desktop layout keeps its author line, outside portraits,
  // hover actions, and thread summary.
  const groupPhone = createMediaQuery("(max-width: 900px)");
  // A Group main stream on a touch layout (phone, wide touch, or no-hover)
  // reads the same Sheet as a long press; a Group Thread keeps its existing
  // phone tap sheet untouched.
  const groupTouch = () => groupStream() && compactActions();
  const threadTapSheet = () =>
    Boolean(chat.team.group()) && props.view.thread !== undefined && chat.chrome.mobile() === true;
  const replyLabel = (count: number) =>
    count > 0
      ? t(count === 1 ? "group.threads.reply.one" : "group.threads.reply.other", { count })
      : t("group.threads.draft");
  const knownBot = (id: string) =>
    props.identity.botOf(id) ?? (chat.team.bot()?.id === id ? chat.team.bot() : null);
  const knownUser = (id: string) =>
    id === chat.workspace.account().id
      ? { display_name: chat.workspace.account().display_name }
      : (chat.workspace.users().find((known) => known.id === id) ?? null);
  // The real person or Bot behind a Message, when the Space lists it. A
  // deleted or unknown identity keeps no avatar; a Thread summary never
  // invents a participant the Group does not know.
  const groupAvatar = (
    author: { kind: "user" | "bot"; id: string } | null | undefined,
  ): GroupAvatar | null => {
    if (!author) return null;
    if (author.kind === "bot") {
      const bot = knownBot(author.id);
      return bot ? { kind: "bot", name: bot.name, picture: bot.picture } : null;
    }
    const user = knownUser(author.id);
    return user ? { kind: "user", name: user.display_name } : null;
  };
  // Only ids the wire recorded and the Space still resolves name a Bot
  // mention; the renderer matches the exact literal `@name` token.
  const groupMentionBots = (message: Message) =>
    (message.mentions ?? []).flatMap((id) => {
      const bot = props.identity.botOf(id);
      return bot ? [{ name: bot.name, picture: bot.picture }] : [];
    });
  const groupMentionUsers = (message: Message) =>
    (message.mentions ?? []).flatMap((id) => {
      const user = knownUser(id);
      return user ? [{ name: user.display_name }] : [];
    });

  const [openCredentialId, setOpenCredentialId] = createSignal<string | null>(null);
  // One Message bubble's context menu at a time, owned here so opening another
  // bubble closes the first. The anchor is a focusable control inside the same
  // Message: the bubble itself is a plain div, and the menu returns the
  // keyboard to a real control (and to the same Modal's focus owner).
  const [bubbleMenu, setBubbleMenu] = createSignal<{
    messageId: string;
    anchor: HTMLElement;
    point: { x: number; y: number } | null;
    sheet: boolean;
    mode?: "context" | "byline" | "continued" | "sheet";
    narrow?: boolean;
  } | null>(null);
  // The one-to-one desktop toolbar switches to its narrow form when the
  // stream's own content box is under 640px, not when the viewport is.
  const [flowWidth, setFlowWidth] = createSignal<number | null>(null);
  const dmNarrow = () => {
    const width = flowWidth();
    return width !== null && width < 640;
  };
  const groupNarrow = () => {
    if (!groupStream() || groupPhone()) return false;
    const width = flowWidth();
    return width !== null && width < 470;
  };
  // A loaded earlier page puts a new first row ahead of what was the window's
  // first row; that old first row stays a visible boundary so the two windows
  // never read as one uninterrupted run.
  const [windowStartIds, setWindowStartIds] = createSignal<ReadonlySet<string>>(new Set());
  let previousFirstRowId: string | null = null;
  createEffect(
    () => chat.session.conversationId(),
    () => {
      previousFirstRowId = null;
      setWindowStartIds((current) => (current.size === 0 ? current : new Set<string>()));
    },
  );
  createEffect(
    () => visibleRows().map((row) => row.message.id),
    (ids) => {
      const firstId = ids[0] ?? null;
      if (previousFirstRowId !== null && firstId !== previousFirstRowId) {
        const kept = ids.includes(previousFirstRowId);
        if (kept) {
          const previous = previousFirstRowId;
          setWindowStartIds((current) => {
            if (current.has(previous)) return current;
            const next = new Set(current);
            next.add(previous);
            return next;
          });
        }
      }
      previousFirstRowId = firstId;
    },
  );
  const windowStart = (messageId: string) => windowStartIds().has(messageId);
  createEffect(
    () => `${chat.session.conversationId()}|${chat.chrome.retiring() === true ? "1" : "0"}`,
    () => {
      setBubbleMenu(null);
    },
  );
  createEffect(
    () => {
      const current = bubbleMenu();
      return (
        current !== null &&
        !props.timeline.rows().some((row) => row.message.id === current.messageId)
      );
    },
    (missing) => {
      if (missing) setBubbleMenu(null);
    },
  );
  function messageMenuAnchor(bubble: HTMLElement): HTMLElement {
    const article = bubble.closest("article");
    if (threadTapSheet()) {
      return article?.querySelector<HTMLElement>(".chat__bubble-sheet-trigger") ?? bubble;
    }
    if (!chat.team.group()) {
      if (compactActions()) {
        return article?.querySelector<HTMLElement>(".chat__message-trigger") ?? bubble;
      }
      const menu = article?.querySelector<HTMLElement>(".chat__message-menu");
      if (menu) return menu;
      const copy = article?.querySelector<HTMLElement>(".chat__copy");
      if (copy) return copy;
      return article?.querySelector<HTMLElement>(".chat__message-trigger") ?? bubble;
    }
    return (
      article?.querySelector<HTMLElement>(".chat__message-trigger") ??
      article?.querySelector<HTMLElement>(".chat__continued-menu") ??
      article?.querySelector<HTMLElement>(".chat__message-menu") ??
      article?.querySelector<HTMLElement>(".chat__turn-copy") ??
      article?.querySelector<HTMLElement>(".chat__reply") ??
      bubble
    );
  }
  let streamEl: HTMLDivElement | undefined;
  const [streamElement, setStreamElement] = createSignal<HTMLDivElement | undefined>();
  // The long-press recognizer opens the same Sheet as the row's own trigger.
  const articleSheetOpeners = new WeakMap<HTMLElement, (paragraph: Element | null) => boolean>();
  createEffect(
    () => ({
      stream: streamElement(),
      thread: props.view.thread !== undefined,
    }),
    ({ stream, thread }) => {
      if (!stream || thread || typeof ResizeObserver !== "function") return;
      const measure = (width: number) => {
        if (Number.isFinite(width) && width > 0) setFlowWidth(width);
      };
      const syncScrollbarShift = () => {
        const scrollbar = Math.max(0, stream.offsetWidth - stream.clientWidth);
        stream.style.setProperty("--chat-stream-shift", `${scrollbar / 2}px`);
      };
      syncScrollbarShift();
      const style = getComputedStyle(stream, null);
      const padding =
        (Number.parseFloat(style.paddingLeft) || 0) + (Number.parseFloat(style.paddingRight) || 0);
      if (stream.clientWidth > 0) measure(stream.clientWidth - padding);
      const observer = new ResizeObserver((entries) => {
        syncScrollbarShift();
        const entry = entries[entries.length - 1];
        const width = entry?.contentRect?.width ?? stream.clientWidth - padding;
        measure(width);
      });
      observer.observe(stream);
      return () => observer.disconnect();
    },
  );

  // The shared touch recognizer serves the one-to-one stream and the Group
  // main stream. A finger acts on a bubble's ordinary body; links, quotes,
  // files, code, tables, cards, topic entries, and controls yield to their own
  // behavior inside the recognizer. A Group Thread keeps its existing touch
  // behavior.
  const longPress = attachLongPress({
    resolve: (event) => {
      if (!privateChat() && !groupStream()) return null;
      const target = event.target instanceof Element ? event.target : null;
      if (target === null) return null;
      const bubble = target.closest<HTMLElement>(".chat__bubble");
      if (bubble === null) return null;
      const article = bubble.closest<HTMLElement>("article[data-message]");
      if (!article || !(streamEl?.contains(article) ?? false)) return null;
      const paragraph = target.closest("p, li, h1, h2, h3, h4, h5, h6");
      return {
        element: bubble,
        eventTarget: target,
        paragraph: paragraph !== null && bubble.contains(paragraph) ? paragraph : null,
      };
    },
    onTrigger: (target) => {
      const article = target.element.closest<HTMLElement>("article[data-message]");
      if (!article) return;
      articleSheetOpeners.get(article)?.(target.paragraph);
    },
    isBlocked: () => bubbleMenu() !== null || dm.selection.active() !== null,
  });
  onCleanup(() => longPress.dispose());
  // Picking mode is an explicit choice to act on one Message. A no-bubble row
  // (a pure File or Card delivery) has no body text to tap, so a press on its
  // existing delivery entry opens the same Sheet while picking; normal mode
  // never intercepts the File's own preview or drag.
  createEffect(
    () => (privateChat() || groupStream()) && dm.picking(),
    (picking) => {
      if (!picking) return;
      const onClickCapture = (event: MouseEvent) => {
        if (event.defaultPrevented) return;
        const target = event.target instanceof Element ? event.target : null;
        const article = target?.closest<HTMLElement>("article[data-message]");
        if (!article || !(streamEl?.contains(article) ?? false)) return;
        if (article.querySelector(".chat__bubble") !== null) return;
        if (articleSheetOpeners.get(article)?.(null) !== true) return;
        event.preventDefault();
        event.stopImmediatePropagation();
      };
      document.addEventListener("click", onClickCapture, true);
      return () => document.removeEventListener("click", onClickCapture, true);
    },
  );

  createEffect(
    () => chat.session.conversationId(),
    (conversation, previous) => {
      if (previous === undefined || conversation === previous) return;
      longPress.cancel();
      dm.selection.end({ restoreFocus: false });
      dm.cancelPicking();
      dm.dismissHint();
      dm.clearCopyFailure();
      clearTouchScroll();
      clearWheelScroll();
    },
  );
  onCleanup(() => {
    clearTouchScroll();
    clearWheelScroll();
  });

  let hintScrollStart: number | null = null;
  let touchScrollMoved = false;
  let touchScrollActive = false;
  let touchScrollInertia = false;
  let touchScrollIdleTimer: ReturnType<typeof setTimeout> | null = null;
  let wheelScrollIgnoring = false;
  let wheelIdleTimer: ReturnType<typeof setTimeout> | null = null;
  const clearTouchScroll = () => {
    hintScrollStart = null;
    touchScrollMoved = false;
    touchScrollActive = false;
    touchScrollInertia = false;
    if (touchScrollIdleTimer !== null) {
      clearTimeout(touchScrollIdleTimer);
      touchScrollIdleTimer = null;
    }
  };
  const clearWheelScroll = () => {
    wheelScrollIgnoring = false;
    if (wheelIdleTimer !== null) {
      clearTimeout(wheelIdleTimer);
      wheelIdleTimer = null;
    }
  };
  // Opening a Thread leaves the main Group composer mounted but hidden.
  const holdHintSurface = () => privateChat() || (groupStream() && props.view.activeThread == null);
  function maybeShowHoldHint() {
    if (
      !holdHintSurface() ||
      hintScrollStart === null ||
      streamEl === undefined ||
      wheelScrollIgnoring ||
      (!touchScrollMoved && !touchScrollInertia)
    ) {
      return;
    }
    if (Math.abs(streamEl.scrollTop - hintScrollStart) < HOLD_SCROLL_DISTANCE_PX) return;
    const active = document.activeElement;
    const editing =
      active instanceof HTMLElement &&
      (active.isContentEditable ||
        active.matches("input, textarea, select, [contenteditable='true'], [contenteditable='']"));
    const overlayOpen =
      typeof document !== "undefined" &&
      document.querySelector(
        '[role="dialog"], [role="menu"], [role="listbox"], .popover, [data-message-menu]',
      ) !== null;
    if (
      (chat.session.draft() ?? "") !== "" ||
      editing ||
      props.view.holdHintBlocked === true ||
      dm.picking() ||
      dm.selection.active() !== null ||
      bubbleMenu() !== null ||
      overlayOpen
    ) {
      return;
    }
    dm.maybeShowHoldHint(true);
  }

  function onStreamPointerDown(event: PointerEvent) {
    if (!holdHintSurface()) return;
    if (event.pointerType !== "touch") {
      clearTouchScroll();
      return;
    }
    clearTouchScroll();
    hintScrollStart = streamEl?.scrollTop ?? null;
    touchScrollActive = true;
    touchScrollMoved = false;
  }
  function onStreamPointerMove(event: PointerEvent) {
    if (
      !holdHintSurface() ||
      event.pointerType !== "touch" ||
      !touchScrollActive ||
      hintScrollStart === null
    ) {
      return;
    }
    touchScrollMoved = true;
  }
  function onStreamPointerEnd(event: PointerEvent) {
    if (!holdHintSurface() || event.pointerType !== "touch") return;
    touchScrollActive = false;
    if (touchScrollMoved) {
      touchScrollInertia = true;
      if (touchScrollIdleTimer !== null) clearTimeout(touchScrollIdleTimer);
      touchScrollIdleTimer = setTimeout(() => {
        touchScrollIdleTimer = null;
        if (!touchScrollActive) {
          touchScrollInertia = false;
          hintScrollStart = null;
          touchScrollMoved = false;
        }
      }, 320);
    } else {
      hintScrollStart = null;
      touchScrollMoved = false;
    }
  }
  function onStreamWheel() {
    if (!holdHintSurface()) return;
    clearTouchScroll();
    wheelScrollIgnoring = true;
    if (wheelIdleTimer !== null) clearTimeout(wheelIdleTimer);
    wheelIdleTimer = setTimeout(() => {
      wheelIdleTimer = null;
      wheelScrollIgnoring = false;
    }, 240);
  }
  // The end mark's own ref is kept beside the signal the observer effect
  // tracks, so the scroll handler and the effect cleanup never read reactive
  // state outside a tracking scope.
  let streamEndEl: HTMLDivElement | undefined;
  const [streamEnd, setStreamEnd] = createSignal<HTMLDivElement | undefined>(undefined, {
    ownedWrite: true,
  });
  // The Group's follow reference: the stream's full scroll range (its foot)
  // when the reader was last near it, and the last scrollTop seen. A scroll
  // that does not move the reader above that reference (a content growth, a
  // scroll anchor, a programmatic catch-up) is never read as the reader
  // leaving, so an asynchronous growth step cannot cancel following.
  let groupFootScrollTop: number | null = null;
  let groupLastScrollTop: number | null = null;
  // ScrollTop set by `followGroupFoot`. When a queued scroll lands at this
  // target after another 2–24px async growth arrives, we still finish catching
  // up to the new foot without snapping manual downward scrolls.
  let groupProgrammaticTarget: number | null = null;
  // A late Thread summary can split a continuation or add a topic row in the
  // middle of what the reader is looking at. Keep the affected visible Message
  // bubble where it was (or the first visible one when the change is above the
  // viewport) instead of letting the new byline and row margin push the reading
  // position down.
  const groupVisibleBubbleTops = new Map<string, { article: HTMLElement; top: number }>();
  const changedGroupRows = new Set<string>();
  let groupAnchorTarget: number | null = null;
  let anchorFrame: number | undefined;
  let liveEl: HTMLDivElement | undefined;
  let credentialTrigger: HTMLButtonElement | undefined;

  function anchorBubbleOf(article: HTMLElement): HTMLElement {
    return article.querySelector<HTMLElement>(".chat__bubble") ?? article;
  }

  function captureGroupScrollAnchor(): void {
    const stream = streamEl;
    groupVisibleBubbleTops.clear();
    if (!groupStream() || !stream?.isConnected) return;
    const streamRect = stream.getBoundingClientRect();
    if (streamRect.height <= 0) return;
    for (const article of stream.querySelectorAll<HTMLElement>("article[data-message]")) {
      const id = article.dataset.message;
      if (id === undefined || id === "") continue;
      const rect = anchorBubbleOf(article).getBoundingClientRect();
      if (rect.bottom <= streamRect.top + 1 || rect.top >= streamRect.bottom - 1) continue;
      groupVisibleBubbleTops.set(id, { article, top: rect.top - streamRect.top });
    }
  }

  function restoreGroupScrollAnchor(): void {
    const stream = streamEl;
    if (!groupStream() || !stream?.isConnected || groupVisibleBubbleTops.size === 0) return;
    const foot = stream.scrollHeight - stream.clientHeight;
    if (foot - stream.scrollTop <= GROUP_FOOT_TOLERANCE) return;
    // A split grows both above and below the bubble. While still following
    // the previous foot, let the end mark track both changes; a partial
    // byline-only scroll would turn following off before the observer runs.
    if (
      groupFootScrollTop !== null &&
      groupFootScrollTop - stream.scrollTop < GROUP_FOOT_TOLERANCE
    ) {
      return;
    }
    let anchor: { article: HTMLElement; top: number } | undefined;
    for (const [id, snapshot] of groupVisibleBubbleTops) {
      if (!stream.contains(snapshot.article)) continue;
      anchor ??= snapshot;
      if (changedGroupRows.has(id)) {
        anchor = snapshot;
        break;
      }
    }
    if (!anchor) return;
    const top =
      anchorBubbleOf(anchor.article).getBoundingClientRect().top -
      stream.getBoundingClientRect().top;
    const delta = top - anchor.top;
    if (Math.abs(delta) <= 0.5) return;
    const next = Math.min(Math.max(0, stream.scrollTop + delta), Math.max(0, foot));
    if (Math.abs(next - stream.scrollTop) <= 0.5) return;
    stream.scrollTop = next;
    groupAnchorTarget = stream.scrollTop;
  }

  // Coalesce actual byline/topic transitions, not Thread list refreshes. Let
  // the seam settle before storing the next snapshot (including any new rows).
  function preserveGroupAnchor(id: string) {
    if (groupVisibleBubbleTops.size === 0) return;
    changedGroupRows.add(id);
    if (anchorFrame !== undefined) return;
    const finish = () => {
      restoreGroupScrollAnchor();
      anchorFrame = undefined;
      changedGroupRows.clear();
      captureGroupScrollAnchor();
    };
    if (typeof requestAnimationFrame !== "function") {
      queueMicrotask(finish);
      return;
    }
    anchorFrame = requestAnimationFrame(() => {
      restoreGroupScrollAnchor();
      anchorFrame = requestAnimationFrame(finish);
    });
  }

  createEffect(
    () => (groupStream() && streamElement() ? visibleRows() : null),
    (rows) => {
      if (!rows) return;
      queueMicrotask(() => {
        if (changedGroupRows.size === 0) captureGroupScrollAnchor();
      });
    },
  );
  createEffect(
    () => chat.session.conversationId(),
    () => {
      return () => {
        if (anchorFrame !== undefined) cancelAnimationFrame(anchorFrame);
        anchorFrame = undefined;
        groupVisibleBubbleTops.clear();
        changedGroupRows.clear();
        groupAnchorTarget = null;
      };
    },
  );

  function followGroupFoot(stream: HTMLDivElement) {
    const before = stream.scrollTop;
    props.timeline.onGroupResize();
    const after = stream.scrollTop;
    if (after !== before) {
      const clamped = Math.min(after, Math.max(0, stream.scrollHeight - stream.clientHeight));
      groupFootScrollTop = clamped;
      groupLastScrollTop = clamped;
      groupProgrammaticTarget = clamped;
    }
  }

  // The end mark sits at the stream's true bottom edge (see ChatView.css). While
  // the reader is inside the 24px follow band, pin it to the viewport's bottom
  // pixel so any content growth leaves the view; beyond the band it returns to
  // the stream end, clear of the viewport.
  function pinStreamEnd(gap: number) {
    if (streamEndEl === undefined) return;
    const pin = gap > 0 && gap < GROUP_FOOT_TOLERANCE ? gap : 0;
    streamEndEl.style.setProperty("--chat-stream-end-pin", `${pin}px`);
  }

  // The control the reader last focused inside one of this timeline's
  // Activity cards, kept by its Run. A frozen card moves from the live strip
  // into the stream when its reply lands; it is rendered from the same
  // snapshot, so the path to the same control restores the reader's focus.
  let focusedActivity: { run: string; element: Element; path: number[] } | null = null;

  function controlPath(article: Element, element: Element): number[] {
    const path: number[] = [];
    let node: Element | null = element;
    while (node !== null && node !== article) {
      const parent: Element | null = node.parentElement;
      if (parent === null) break;
      path.unshift(Array.prototype.indexOf.call(parent.children, node));
      node = parent;
    }
    return path;
  }

  function controlAt(article: Element, path: readonly number[]): HTMLElement | null {
    let node: Element | undefined = article;
    for (const index of path) {
      node = node?.children[index];
      if (node === undefined) return null;
    }
    return node instanceof HTMLElement ? node : null;
  }

  function rememberActivityFocus(event: FocusEvent) {
    const target = event.target;
    if (!(target instanceof Element)) {
      focusedActivity = null;
      return;
    }
    const article = target.closest("article.activity");
    if (
      !article ||
      (!(streamEl?.contains(article) ?? false) && !(liveEl?.contains(article) ?? false))
    ) {
      focusedActivity = null;
      return;
    }
    const run = article.getAttribute("data-run");
    if (!run) return;
    focusedActivity = { run, element: target, path: controlPath(article, target) };
  }

  if (typeof document !== "undefined") {
    document.addEventListener("focusin", rememberActivityFocus);
    onCleanup(() => document.removeEventListener("focusin", rememberActivityFocus));
  }

  createEffect(
    () => {
      const id = openCredentialId();
      return id !== null && !chat.session.credentials().some((item) => item.request === id);
    },
    (missing) => {
      if (missing) setOpenCredentialId(null);
    },
  );

  // Answered Approval Cards and Credential Cards keep their chronological
  // place in the conversation. Each one is placed before the first Message
  // that arrived after it, so later Messages render below the Card instead of
  // the Card sinking to the foot of the stream. Cards are stored by their own
  // object reference (never wrapped) so `<For>` keeps mounted DOM nodes and
  // focus intact across refreshes.
  const cardPlacement = createMemo(() => {
    const rows = props.timeline.rows();
    // A terminal Skill save Card that settles an earlier pending Card has no
    // row, so a Card that would sit before it waits for the next visible row
    // instead (or trails when there is none).
    const visible = new Set(visibleRows());
    const nextVisible: number[] = [];
    let next = -1;
    for (let index = rows.length - 1; index >= 0; index -= 1) {
      const row = rows[index];
      if (row !== undefined && visible.has(row)) next = index;
      nextVisible[index] = next;
    }
    const before = new Map<number, TimelineCard[]>();
    const trailingApprovals: TimelineCard[] = [];
    const trailingCredentials: TimelineCard[] = [];
    const ordered: { item: TimelineCard; seq: string }[] = [];

    const approvalSeqOf = (card: GroupApproval) =>
      isAudienceApproval(card)
        ? undefined
        : (chat.session.approvalSeqs()?.[card.approval] ?? card.seq);
    for (const card of props.status.ended()) {
      const seq = approvalSeqOf(card);
      if (seq === undefined || seq === "") {
        trailingApprovals.push(card);
        continue;
      }
      ordered.push({ item: card, seq });
    }
    for (const card of chat.session.credentials()) {
      const seq = chat.session.credentialSeqs()?.[card.request] ?? card.seq;
      if (seq === undefined || seq === "") {
        trailingCredentials.push(card);
        continue;
      }
      ordered.push({ item: card, seq });
    }
    ordered.sort((left, right) => compareSeq(left.seq, right.seq));
    const trailing: TimelineCard[] = [...trailingApprovals];
    for (const { item, seq } of ordered) {
      const at = rows.findIndex((row) => {
        const rowSeq = row.message.seq;
        return rowSeq !== undefined && rowSeq !== "" && compareSeq(rowSeq, seq) > 0;
      });
      if (at < 0) {
        trailing.push(item);
        continue;
      }
      const placed = nextVisible[at] ?? -1;
      if (placed < 0) {
        trailing.push(item);
        continue;
      }
      const known = before.get(placed);
      if (known) known.push(item);
      else before.set(placed, [item]);
    }
    trailing.push(...trailingCredentials);
    return { before, trailing };
  });
  const cardsBefore = (index: number) => cardPlacement().before.get(index) ?? [];
  const cardsTrailing = () => cardPlacement().trailing;

  function currentApproval(approval: Accessor<GroupApproval>) {
    const bot = () => props.identity.botOf(approval().bot);
    const draftEditable = () => {
      chat.workspace.commands.connectionRevision?.();
      return chat.workspace.commands.supportsOutgoingDraftEdits?.() ?? false;
    };
    return (
      <Show
        when={isAudienceApproval(approval()) ? (approval() as ApprovalAudienceView) : null}
        fallback={
          <ApprovalCard
            approval={approval() as Approval}
            computer={chat.session.computer()}
            computers={chat.session.computers()}
            homeComputer={chat.team.bot()?.computer ?? null}
            botName={bot()?.name ?? props.status.botName()}
            botPicture={bot()?.picture ?? chat.team.bot()?.picture ?? undefined}
            canLasting={
              soloGroup() ||
              (!chat.team.group() &&
                (chat.team.bot() == null || chat.team.bot()?.owner === chat.workspace.account().id))
            }
            group={!soloGroup() && !!chat.team.group()}
            machineOwnerFirstUse={machineOwnerFirstUse(approval() as Approval)}
            allowAllOffered={
              (soloGroup() || !chat.team.group()) &&
              waitingThreadsMatch() &&
              props.status
                .waiting()
                .every(
                  (card) =>
                    (!("reason" in card) || card.reason !== "cross_computer_pivot") &&
                    (!("reason" in card) || card.reason !== "computer_permission") &&
                    (!("reason" in card) || card.reason !== "app_access") &&
                    (!("reason" in card) || card.reason !== "app_foreground") &&
                    !("outgoing_draft" in card && card.outgoing_draft != null) &&
                    !("http_fill_origin" in card && card.http_fill_origin != null),
                )
            }
            pending={chat.session.deciding() === approval().approval}
            readOnly={unavailable()}
            draftEditable={draftEditable()}
            onOpenApprovalsSettings={chat.actions.onOpenApprovalsSettings}
            onPermissionGuide={(approval, permission) =>
              requestComputerPermissionGuide(chat.workspace.commands, approval, permission)
            }
            stack={props.status.waiting()}
            position={props.timeline.position()}
            onDecide={chat.session.onDecide}
            onNavigate={(step) => props.timeline.show(step)}
            threadSource={approvalThreadSource(approval())}
            onAllowAll={
              chat.team.group() && !soloGroup()
                ? undefined
                : () =>
                    chat.session.onAllowAll(
                      props.status
                        .waiting()
                        .filter(
                          (card): card is Approval =>
                            !isAudienceApproval(card) &&
                            card.reason !== "computer_permission" &&
                            card.reason !== "app_access" &&
                            card.reason !== "app_foreground" &&
                            (card.outgoing_draft === undefined || card.outgoing_draft === null) &&
                            (card.http_fill_origin === undefined || card.http_fill_origin === null),
                        ),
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
            viewer={chat.workspace.account().id}
            waitingName={props.identity.userNameOf(card().waiting_on)}
            position={props.timeline.position()}
            total={props.status.waiting().length}
            onNavigate={(step) => props.timeline.show(step)}
            threadSource={approvalThreadSource(card())}
            canAnswer={
              card().can_answer === true &&
              (card().direct === true || canPostGroup(chat.team.group(), chat.workspace.account()))
            }
            pending={chat.session.deciding() === card().approval}
            draftEditable={draftEditable()}
            computer={chat.session.computer()}
            computers={chat.session.computers()}
            onPermissionGuide={(approval, permission) =>
              requestComputerPermissionGuide(chat.workspace.commands, approval, permission)
            }
            onDecide={(approval, allow, outgoingDraft, lasting) =>
              chat.session.onDecide(approval, allow, lasting === true, outgoingDraft)
            }
          />
        )}
      </Show>
    );
  }

  const activities = createMemo(() => {
    if (chat.team.group()) return props.view.activities ?? [];
    const activity = chat.session.activity();
    return activity ? [activity] : [];
  });
  // Every row names its Run's activity; one index keeps that lookup O(1)
  // instead of a linear scan of the whole Run list for each rendered Message.
  const activityIndex = createMemo(() => {
    const index = new Map<string, RunActivity>();
    for (const entry of activities()) index.set(entry.run, entry);
    return index;
  });

  const [expandedActivityRun, setExpandedActivityRun] = createSignal<string | null>(null);
  const [heldActivity, setHeldActivity] = createSignal<RunActivity | null>(null);
  let lastExpandedSnapshot: RunActivity | null = null;
  let previousActivityRuns = new Set<string>();
  let shownConversation: string | undefined;
  let seenUserMessageCount: number | undefined;

  createEffect(
    () => chat.session.conversationId(),
    (conversation) => {
      if (shownConversation !== undefined && conversation !== shownConversation) {
        lastExpandedSnapshot = null;
        previousActivityRuns = new Set();
        setExpandedActivityRun(null);
        setHeldActivity(null);
      }
      shownConversation = conversation;
    },
  );

  // A new Message the signed-in User sent ends the previous Run's frozen view;
  // another Group member's Message and the Bot's reply to that same Run do not.
  createEffect(
    () => {
      let count = 0;
      for (const message of chat.session.messages()) {
        if (message.author.kind === "user" && message.author.id === chat.workspace.account().id) {
          count += 1;
        }
      }
      return count;
    },
    (count) => {
      if (seenUserMessageCount !== undefined && count > seenUserMessageCount) {
        lastExpandedSnapshot = null;
        setExpandedActivityRun(null);
        setHeldActivity(null);
      }
      seenUserMessageCount = count;
    },
  );

  // Keep a completed Run's last snapshot while its opened panel stays on
  // screen: the live projection drops the Run the moment it ends, and the
  // reader should read the end, not watch the panel vanish.
  createEffect(
    () => ({
      current: activities(),
      index: activityIndex(),
      expanded: expandedActivityRun(),
      failed: props.status.failed(),
      waiting:
        props.status.waitingForAnswer() ||
        props.status.waiting().length > 0 ||
        props.status.questionWaiting() ||
        props.status.credentialWaiting() ||
        props.status.controlRequest() !== null,
      stoppedRun: chat.session.stopped()?.run ?? null,
    }),
    ({ current, index, expanded, failed, waiting, stoppedRun }) => {
      const runs = new Set(current.map((entry) => entry.run));
      const added = current.filter((entry) => !previousActivityRuns.has(entry.run));
      previousActivityRuns = runs;
      if (expanded === null) {
        lastExpandedSnapshot = null;
        setHeldActivity(null);
        return;
      }
      if (stoppedRun === expanded) {
        // The opened row is the stopped Run in the stream; another live Run
        // taking the strip does not fold the reader's view of that work.
        return;
      }
      const matching = index.get(expanded);
      if (matching) {
        lastExpandedSnapshot = matching;
        setHeldActivity(null);
        return;
      }
      if (waiting) {
        // The Run stepped aside for its Card: neither finished nor stopped.
        lastExpandedSnapshot = null;
        setHeldActivity(null);
        setExpandedActivityRun(null);
        return;
      }
      if (added.length > 0) {
        // Another Run took the slot; the opened panel belongs to the new work.
        lastExpandedSnapshot = null;
        setHeldActivity(null);
        setExpandedActivityRun(null);
        return;
      }
      const last = lastExpandedSnapshot;
      if (
        last &&
        last.run === expanded &&
        !failed &&
        !last.stopped &&
        !last.failed &&
        !last.completed &&
        stoppedRun !== expanded
      ) {
        setHeldActivity({ ...last, completed: true });
      }
    },
  );

  // A completed snapshot stays in the live strip until its Bot reply lands.
  // Once the reply is in the stream, the frozen card reads above that reply
  // (process first, conclusion after it) instead of below it.
  const heldAnchorId = createMemo(() => {
    if (quietGroupStream()) return null;
    const held = heldActivity();
    if (!held?.completed || expandedActivityRun() !== held.run) return null;
    if (activityIndex().has(held.run)) return null;
    const rows = props.timeline.rows();
    const reply =
      rows.find((row) => row.message.author.kind === "bot" && row.message.run === held.run) ??
      rows.find(
        (row) => row.message.author.kind === "bot" && row.message.run_summary?.run === held.run,
      );
    return reply?.message.id ?? null;
  });

  const anchoredHeld = createMemo(() => {
    if (quietGroupStream()) return null;
    const held = heldActivity();
    if (
      !held ||
      props.status.failed() ||
      expandedActivityRun() !== held.run ||
      heldAnchorId() === null
    ) {
      return null;
    }
    return held;
  });

  // The single Chat's fold state for image and document groups. Keys carry
  // the Conversation and the group's own Message/File identity, so a refresh
  // or a server update keeps the reader's choice and another Chat never
  // inherits it.
  const localFoldController = createFoldController();
  const foldController = () => props.view.fold ?? localFoldController;

  // Document groups for the single Chat: consecutive ordinary documents inside
  // one Message, and pure-document Bot Messages from one Run continuing that
  // group only when no time group, Card, activity row, compaction mark, or
  // deep-link history gap separates them.
  const documentGroups = createMemo<{
    groups: MessageDocumentGroup[];
    byMessage: Map<string, MessageDocumentGroup[]>;
  }>(() => {
    if (chat.team.group()) return { groups: [], byMessage: new Map() };
    const rows = props.timeline.rows();
    const messages = rows.map((row) => row.message);
    const detached = new Set(chat.session.detachedMessageIds() ?? []);
    const items = messages.map((message, index) => {
      const before = index > 0 ? messages[index - 1] : undefined;
      const breakBefore =
        !before ||
        startsTimeGroup(before, message) ||
        cardsBefore(index).length > 0 ||
        (heldAnchorId() === message.id && anchoredHeld() !== null) ||
        before.compacted === true ||
        // A deep-linked Message prepended ahead of the loaded page cannot
        // prove continuity with what follows it for this Conversation.
        detached.has(before.id);
      return { message, fileIds: messageFiles(message), breakBefore };
    });
    return groupDocumentMessages(items, chat.session.files(), chat.session.conversationId());
  });

  // When loading an earlier page extends a document group backward, its key
  // moves from the old first Message to the earlier one. Move the remembered
  // open/auto state to the new identity before a reader's manual choice could
  // be misread as an automatic opening of the active row.
  createEffect(
    () => {
      if (chat.team.group()) return [];
      const groups = documentGroups().groups;
      if (groups.length === 0) return [];
      const snapshot = foldController().snapshot();
      const currentKeys = new Set(groups.map((group) => group.key));
      const plans: [string, string][] = [];
      for (const group of groups) {
        let found: string | null = null;
        for (const part of group.parts) {
          for (const fileId of part.fileIds) {
            const candidate = `doc:${group.chatId}:${part.messageId}:${fileId}`;
            if (candidate === group.key || currentKeys.has(candidate)) continue;
            if (!(candidate in snapshot)) continue;
            found = candidate;
            break;
          }
          if (found !== null) break;
        }
        if (found !== null) plans.push([found, group.key]);
      }
      return plans;
    },
    (plans) => {
      for (const [from, to] of plans) foldController().adoptState(from, to);
    },
  );

  // A Message whose only Files are rows of an earlier Message's document sheet
  // keeps its article but no longer needs a row box of its own: `display:
  // contents` removes the row gap around the hidden continuation.
  const docContinuation = (messageId: string) =>
    !chat.team.group() &&
    (documentGroups()
      .byMessage.get(messageId)
      ?.some((group) => group.firstMessageId !== messageId) ??
      false);

  const liveActivities = (): RunActivity[] => {
    const current = activities();
    const held = heldActivity();
    const shownByStream = props.status.failed() ? new Set(activityIndex().keys()) : null;
    const list =
      held !== null &&
      expandedActivityRun() === held.run &&
      heldAnchorId() === null &&
      !activityIndex().has(held.run)
        ? [...current, held]
        : current;
    // The failed main Run already sits in the stream through CurrentActivity;
    // the live strip keeps only work that is still able to run.
    return shownByStream === null ? list : list.filter((entry) => !shownByStream.has(entry.run));
  };

  function anchoredArticle(run: string): HTMLElement | null {
    if (!streamEl) return null;
    for (const child of Array.from(streamEl.children)) {
      if (
        child instanceof HTMLElement &&
        child.classList.contains("activity") &&
        child.dataset.run === run
      ) {
        return child;
      }
    }
    return null;
  }

  // When the frozen card moves from the live strip into the stream, put focus
  // back on the same control of the moved card. If that control is gone (the
  // card's content changed with the snapshot), the card's own head takes it so
  // focus is never dropped to the page.
  let anchoredRun: string | null = null;
  createEffect(
    () => anchoredHeld()?.run ?? null,
    (run) => {
      if (run === anchoredRun) return;
      anchoredRun = run;
      if (run === null) return;
      queueMicrotask(() => {
        if (anchoredHeld()?.run !== run) return;
        const focused = focusedActivity;
        if (!focused || focused.run !== run) return;
        const active = document.activeElement;
        if (
          active !== null &&
          active !== document.body &&
          active !== focused.element &&
          active.isConnected
        ) {
          // The reader moved focus elsewhere after the card last held it.
          return;
        }
        const article = anchoredArticle(run);
        if (!article) return;
        const candidate = controlAt(article, focused.path);
        const target =
          (candidate && !candidate.hasAttribute("disabled") ? candidate : null) ??
          article.querySelector<HTMLElement>("button.activity__head");
        if (!target || target.hasAttribute("disabled")) return;
        target.focus();
        if (document.activeElement === target) {
          focusedActivity = { run, element: target, path: controlPath(article, target) };
        }
      });
    },
  );

  function activityRow(activity: Accessor<RunActivity>, stopped = false, jobline = false) {
    const bot = () =>
      chat.team.group() ? props.identity.botOf(activity().bot ?? "") : chat.team.bot();
    const homeId = () => bot()?.computer ?? null;
    const run = () => activity().run;
    const accountOf = () => chat.workspace.account();
    const viewerIsAdmin = () => {
      const account = accountOf();
      return account.role === "owner" || account.role === "admin";
    };
    // A truncated reply keeps its generated text as the Run's Bot Message. A
    // Run with no generated text leaves its failure sentence there instead, so
    // that sentence must not count as kept content for the activity card.
    const hasReply = (runId: string) =>
      chat.session
        .messages()
        .some(
          (message) =>
            message.author.kind === "bot" &&
            (message.run === runId || message.run_summary?.run === runId) &&
            message.text !== activity().error &&
            localizedFailureCopy(message.text, undefined, locale(), viewerIsAdmin()) === null,
        );
    const runReply = (runId: string) => {
      const rows = props.timeline.rows();
      for (let index = rows.length - 1; index >= 0; index -= 1) {
        const message = rows[index]?.message;
        if (
          message?.author.kind === "bot" &&
          (message.run === runId || message.run_summary?.run === runId)
        ) {
          return { message, index };
        }
      }
      return null;
    };
    const createdBotsFor = (message: Message) =>
      message.author.kind === "bot" && chat.team.onCreatedBot
        ? (message.run_summary?.created_bots ?? []).some(
            (result) => props.identity.botOf(result.bot) !== undefined,
          )
        : false;
    const replyCarriesError = (reply: { message: Message; index: number }) =>
      failedActivityCarriesErrorFor({
        group: chat.team.group(),
        message: reply.message,
        activity: activityIndex().get(run()),
        rowIndex: reply.index,
        rowCount: props.timeline.rows().length,
        failed: props.status.failed(),
        hasFilesOrCardOrCreatedBots:
          messageFiles(reply.message).length > 0 ||
          Boolean(reply.message.card) ||
          createdBotsFor(reply.message),
        loc: locale(),
        viewerIsAdmin: viewerIsAdmin(),
      });
    const replyCode = () => {
      const reply = runReply(run());
      if (reply === null) return activityFailureCode(activityIndex().get(run()));
      return bubbleFailureCode(reply.message, activityIndex().get(run()));
    };
    const repeatedFailure = () => {
      const reply = runReply(run());
      if (reply === null) return false;
      return repeatedTransientFailureAt(
        reply.message,
        activityIndex().get(run()),
        props.timeline.rows(),
        reply.index,
        activityIndex(),
        locale(),
        viewerIsAdmin(),
      );
    };
    const hasPriorWork = () => {
      const reply = runReply(run());
      return (
        (activity()?.actions.length ?? 0) > 0 || (reply?.message.run_summary?.action_count ?? 0) > 0
      );
    };
    const previousVisibleMessage = (messageId: string) => {
      const rows = visibleRows();
      const at = rows.findIndex((row) => row.message.id === messageId);
      return at > 0 ? rows[at - 1]?.message : undefined;
    };
    const retryPreviousMessage = () => {
      const reply = runReply(run());
      if (reply === null) return undefined;
      const previous = previousVisibleMessage(reply.message.id);
      const account = accountOf();
      if (
        !canRetryPreviousUserMessage({
          message: reply.message,
          previous,
          accountId: account.id,
          group: Boolean(chat.team.group()),
          thread: props.view.thread !== undefined,
        })
      ) {
        return undefined;
      }
      const code = bubbleFailureCode(reply.message, activityIndex().get(run()));
      const retryable =
        repeatedFailure() ||
        (!hasPriorWork() &&
          isTransientRunFailure(code) &&
          code !== "truncated" &&
          code !== "interrupted");
      return retryable ? previous : undefined;
    };
    const bubbleOffersRecovery = () => {
      const reply = runReply(run());
      if (reply === null) return false;
      const activity = activityIndex().get(run());
      return bubbleTransientRetryEligible({
        message: reply.message,
        activity,
        rows: props.timeline.rows(),
        rowIndex: reply.index,
        group: chat.team.group(),
        account: accountOf(),
        unavailable: unavailable(),
        submitting: false,
        busy: chat.session.busy(),
        retiring: chat.chrome.retiring() === true,
        retrying: false,
        waiting:
          props.status.waitingForAnswer() ||
          props.status.questionWaiting() ||
          props.status.approvalWaiting() ||
          props.status.credentialWaiting() ||
          props.status.controlRequest() !== null ||
          props.status.queueLabel() !== null,
        anyActivityNotFailed: activities().some((entry) => !entry.failed),
        failedActivityCarriesError: replyCarriesError(reply),
      });
    };
    const continueAction = () => {
      if (bubbleOffersRecovery()) return undefined;
      if (
        !chat.chrome.retiring() &&
        !chat.team.group() &&
        !unavailable() &&
        chat.team.bot() &&
        !props.status.questionWaiting() &&
        (props.view.modelReadiness === undefined || props.view.modelReadiness === "ready")
      ) {
        return () => {
          const code = replyCode();
          if (code === "truncated" && !repeatedFailure()) {
            return props.actions.onSend(t("chat.failure.continuePrompt"), []);
          }
          if (code === "interrupted" && !repeatedFailure()) {
            return props.actions.onSend(t("chat.failure.interrupted.continuePrompt"), []);
          }
          const retry = retryPreviousMessage();
          if (retry !== undefined) return props.actions.onSend(retry.text, []);
          return props.actions.onSend(t("chat.activity.continuePrompt"), []);
        };
      }
      if (
        !chat.chrome.retiring() &&
        chat.team.group() &&
        !props.actions.onOpenThread &&
        canPostGroup(chat.team.group(), chat.workspace.account()) &&
        !props.status.questionWaiting() &&
        bot()
      ) {
        return () => {
          const target = bot();
          if (!target) return;
          const code = replyCode();
          const prompt =
            code === "truncated" && !repeatedFailure()
              ? t("chat.failure.continuePrompt")
              : code === "interrupted" && !repeatedFailure()
                ? t("chat.failure.interrupted.continuePrompt")
                : t("chat.activity.continuePrompt");
          return props.actions.onSend(`@${target.name} ${prompt}`, [], {
            mentions: [target.id],
          });
        };
      }
      return undefined;
    };
    const continueLabel = () => {
      if (chat.team.group() || bubbleOffersRecovery()) return undefined;
      return retryPreviousMessage() !== undefined ? t("chat.failure.retry") : undefined;
    };
    return (
      <ActivityCard
        activity={activity()}
        expanded={expandedActivityRun() === run()}
        onExpandChange={(open) => {
          // A failure opens itself from an effect callback; read the Run there
          // explicitly without making the callback track a render signal.
          const runId = untrack(run);
          if (open) {
            setExpandedActivityRun(runId);
          } else {
            setExpandedActivityRun((current) => (current === runId ? null : current));
            setHeldActivity((held) => (held?.run === runId ? null : held));
          }
        }}
        computers={chat.session.computers()}
        viewerId={chat.workspace.account().id}
        botOwner={bot()?.owner}
        botId={bot()?.id ?? null}
        onOpenBotComputerSettings={chat.actions.onOpenBotComputerSettings}
        onOpenComputers={chat.actions.onOpenComputers}
        homeComputer={homeId()}
        homeComputerView={
          chat.team.group()
            ? (chat.session.computers()?.find((known) => known.id === homeId()) ?? null)
            : chat.session.computer()
        }
        thisComputerOffline={thisComputerOffline()}
        thisComputerId={thisComputerId()}
        botName={bot()?.name ?? props.status.botName()}
        botPicture={bot()?.picture ?? chat.team.bot()?.picture}
        files={chat.session.files()}
        viewerIsAdmin={viewerIsAdmin()}
        billingSupportUrl={props.view.billingSupportUrl}
        failed={!stopped && props.status.failed()}
        stopped={stopped}
        hasReply={hasReply(run())}
        repeatedFailure={!stopped && props.status.failed() && repeatedFailure()}
        showBot={!!chat.team.group()}
        jobline={jobline}
        voiceJobline={voiceJobline()}
        paused={connectionUncertain()}
        onOpenSettingsModels={
          chat.actions.onOpenModelsSettings
            ? () => chat.actions.onOpenModelsSettings?.(bot()?.model ?? "__default__")
            : undefined
        }
        onContinue={continueAction()}
        continueLabel={continueLabel()}
        continueDisabled={chat.session.submitting()}
        onOpenRun={
          canReadRun(chat.session.messages(), chat.workspace.account().id, run())
            ? (runId, trigger, focusAction) => chat.actions.onOpenRun?.(runId, trigger, focusAction)
            : undefined
        }
        onOpenPlan={jobline && !voiceJobline() ? chat.actions.onOpenPlan() : undefined}
      />
    );
  }

  // Activity snapshots change on every action. Keep the disclosure and its
  // focus with the Run, not with a snapshot or its position in a Group.
  const CurrentActivity = () => (
    <Show when={!quietGroupStream()}>
      <For each={activities()} keyed={(entry) => entry.run}>
        {(entry) => activityRow(entry)}
      </For>
    </Show>
  );

  // The Conversation an embedded App Card addresses: its Thread in a Group,
  // otherwise the mounted Conversation.
  const cardConversation = (message: Message): string => {
    const group = chat.team.group();
    return group && props.actions.onOpenThread
      ? appContextKey(group.id, message.thread_id ?? message.id)
      : chat.session.conversationId();
  };

  // Whether the reader may answer this Question from the row: a Group needs
  // post authority and an answerable request; a one-to-one Chat names the
  // reader as the acting member.
  const canAnswerQuestion = (question: QuestionView): boolean => {
    const group = chat.team.group();
    if (!group) {
      return question.can_answer ?? question.acting === chat.workspace.account().id;
    }
    const answerable = chat.session.answerableQuestions();
    return (
      question.can_answer ??
      (canPostGroup(group, chat.workspace.account()) &&
        (answerable === undefined || answerable[question.question] !== undefined))
    );
  };

  // The one-to-one empty Chat's Model onboarding, when the Bot is known and
  // the reader can act on it.
  const blockedOnboarding = () => {
    const bot = chat.team.bot();
    const readiness = props.view.modelReadiness;
    if (
      chat.team.group() ||
      unavailable() ||
      !bot ||
      readiness === undefined ||
      readiness === "ready" ||
      (readiness === "model_unavailable" && props.view.canSwitchModel === true)
    ) {
      return null;
    }
    return { bot, readiness };
  };

  // The single Chat and a Group Thread share the one jobline above the
  // composer. A Group's main stream keeps its own header Stop and live strip.
  const singleChat = () => !chat.team.group() || props.view.thread !== undefined;
  const isThread = () => props.view.thread !== undefined;
  const voiceJobline = () => props.view.voiceActive === true;
  // A Group's foot grows when content loads; scroll anchoring and a queued
  // programmatic scroll may move scrollTop without the reader leaving. Only a
  // scroll that really moves above the foot the reader was at pauses
  // following; a downward or unchanged move while the reader is still near
  // the foot is content the timeline should follow.
  function onStreamScroll() {
    const stream = streamEl;
    if (!groupStream() || stream === undefined) {
      props.timeline.onScroll();
      return;
    }
    const adjusting = groupAnchorTarget === stream.scrollTop;
    groupAnchorTarget = null;
    if (adjusting) {
      groupLastScrollTop = stream.scrollTop;
      groupProgrammaticTarget = null;
      pinStreamEnd(stream.scrollHeight - stream.clientHeight - stream.scrollTop);
      props.timeline.onScroll();
      return;
    }
    captureGroupScrollAnchor();
    const foot = stream.scrollHeight - stream.clientHeight;
    const top = stream.scrollTop;
    const gap = foot - top;
    const previous = groupLastScrollTop;
    const programmatic =
      groupProgrammaticTarget !== null &&
      top >= groupProgrammaticTarget &&
      top - groupProgrammaticTarget <= 1;
    groupProgrammaticTarget = null;
    groupLastScrollTop = top;
    pinStreamEnd(gap);
    const reference = groupFootScrollTop;
    const movedUp = previous !== null && top < previous;
    const above = reference === null ? null : reference - top;
    if (gap <= GROUP_FOOT_TOLERANCE) {
      if (programmatic && gap > 1) {
        // A second 2–24px growth arrived while a programmatic foot-follow
        // scroll was queued; keep catching up to the new foot instead of
        // stopping short inside the tolerance band.
        followGroupFoot(stream);
        return;
      }
      // Inside the follow band the timeline keeps following. A clamp or a
      // downward/anchored move names the new foot; a reader who moved up
      // inside the band keeps the foot they left as the reference.
      if (gap <= 1 || !movedUp) groupFootScrollTop = foot;
      props.timeline.onScroll();
      if (movedUp && gap >= GROUP_FOOT_TOLERANCE) {
        // A full tolerance above the foot is leaving: keep following off even
        // at the 24px boundary, where the timeline's gap rule alone would
        // still call it following.
        props.timeline.pauseFollowFoot();
      }
      return;
    }
    if (movedUp || (above !== null && above >= GROUP_FOOT_TOLERANCE)) {
      // The reader moved a full band above the foot they were following.
      props.timeline.onScroll();
      props.timeline.pauseFollowFoot();
      return;
    }
    // The reader did not move up: the foot grew below them, or a queued
    // programmatic scroll is catching up with the new foot. Keep following.
    followGroupFoot(stream);
  }

  const rowStream: MessageRowStream = {
    chat,
    get identity() {
      return props.identity;
    },
    get status() {
      return props.status;
    },
    get timeline() {
      return props.timeline;
    },
    visibleRows,
    rowPositions,
    firstUnreadMessageId,
    cardsBefore,
    summaries,
    waitingThreadMap,
    threadSourceFor: approvalThreadSource,
    activityIndex,
    activities,
    heldAnchorId,
    anchoredHeld,
    expandedActivityRun,
    documentGroups,
    docContinuation,
    foldController,
    skillSaveCards,
    groupStream,
    groupPhone,
    groupTouch,
    groupNarrow,
    threadTapSheet,
    compactActions,
    groupAvatar,
    groupMentionBots,
    groupMentionUsers,
    replyLabel,
    templateLinkStateFor,
    templateCardState,
    activityRow,
    canAnswerQuestion,
    canPostCard,
    canSendCard,
    sendFromCard,
    cardConversation,
    messageMenuAnchor,
    bubbleMenu,
    setBubbleMenu,
    setOpenCredentialId,
    setCredentialTrigger: (trigger) => {
      credentialTrigger = trigger;
    },
    retryingRun,
    setRetryingRun,
    unavailable,
    singleChat,
    dm,
    dmNarrow,
    windowStart,
    preserveGroupAnchor,
    articleSheetOpeners,
  };

  const loadState = () =>
    chat.session.conversationLoadState?.() ??
    (chat.session.conversationLoaded() ? "ready" : "loading");
  const loadingConversation = () => loadState() === "loading";
  const failedConversation = () => loadState() === "failed";
  const readyConversation = () => loadState() === "ready";
  const [loadingVisible, setLoadingVisible] = createSignal(false);
  createEffect(
    () => {
      const state = loadState();
      const conversation = chat.session.conversationId();
      return { state, conversation };
    },
    ({ state }) => {
      setLoadingVisible(false);
      if (state !== "loading") return;
      let live = true;
      const timer = window.setTimeout(() => {
        if (live) setLoadingVisible(true);
      }, LOADING_DELAY_MS);
      return () => {
        live = false;
        window.clearTimeout(timer);
      };
    },
  );

  const Stream = () => (
    <div
      class={`chat__stream${loadingConversation() ? " chat__stream--loading" : ""}${
        groupStream() ? " chat__stream--group" : ""
      }`}
      data-chat-stream="true"
      tabindex="-1"
      ref={(element) => {
        streamEl = element;
        setStreamElement(element);
        props.timeline.setStream(element);
      }}
      onScroll={() => {
        if (touchScrollMoved || touchScrollInertia) {
          if (touchScrollIdleTimer !== null) clearTimeout(touchScrollIdleTimer);
          touchScrollIdleTimer = setTimeout(() => {
            touchScrollIdleTimer = null;
            if (!touchScrollActive) {
              touchScrollInertia = false;
              hintScrollStart = null;
              touchScrollMoved = false;
            }
          }, 320);
        }
        maybeShowHoldHint();
        onStreamScroll();
      }}
      onPointerDown={onStreamPointerDown}
      onPointerMove={onStreamPointerMove}
      onPointerUp={onStreamPointerEnd}
      onPointerCancel={onStreamPointerEnd}
      onWheel={onStreamWheel}
    >
      <Show when={loadingConversation() && loadingVisible()}>
        <div class="chat__loading" role="status">
          <span class="chat__loading-spinner" aria-hidden="true" />
          <span>{t("chat.loading")}</span>
        </div>
      </Show>
      <Show when={failedConversation()}>
        <div class="chat__load-failed" role="status" aria-live="polite">
          <p class="chat__load-failed-title">{t("chat.loadFailed.title")}</p>
          <button
            type="button"
            class="chat__load-failed-retry"
            onClick={() => chat.session.onRetryConversation?.()}
          >
            {t("boot.retry")}
          </button>
        </div>
      </Show>
      <Show when={readyConversation()}>
        {props.leading?.()}
        <Show when={singleChat() && !compactActions() ? props.actions.onQuoteSelection : undefined}>
          {(take) => (
            <QuoteSelection
              root={() => streamEl}
              conversationId={chat.session.conversationId()}
              disabled={
                chat.chrome.retiring() || chat.session.submitting() || props.view.voiceActive
              }
              suppress={dm.selection.active() !== null}
              onQuote={take()}
            />
          )}
        </Show>
        <Show
          when={props.timeline.hasContent()}
          fallback={
            <Show when={!props.view.hideEmpty} fallback={null}>
              <TimelineEmptyState
                view={props.view}
                status={props.status}
                onSuggest={props.actions.onSuggest}
                sharedBotOwnerName={sharedBotOwnerName()}
                suggestions={shownSuggestions()}
                suggestionsLive={suggestionsLive()}
                onSuggestionsBox={(element) => {
                  suggestionsBox = element;
                }}
              />
            </Show>
          }
        >
          <Show when={chat.session.hasEarlierMessages() && chat.session.onLoadEarlierMessages()}>
            <div class="chat__load-earlier">
              <Button
                class="chat__load-earlier-btn"
                disabled={chat.session.loadingEarlierMessages() === true}
                ariaBusy={chat.session.loadingEarlierMessages() === true}
                onClick={async () => {
                  if (!chat.session.onLoadEarlierMessages()) return;
                  props.timeline.pauseFollowFoot();
                  const el = streamEl;
                  const beforeHeight = el?.scrollHeight ?? 0;
                  const beforeTop = el?.scrollTop ?? 0;
                  const loaded = await chat.session.onLoadEarlierMessages()?.();
                  if (loaded !== false && el) {
                    queueMicrotask(() => {
                      const delta = el.scrollHeight - beforeHeight;
                      if (delta > 0) el.scrollTop = beforeTop + delta;
                    });
                  }
                }}
              >
                {chat.session.loadingEarlierMessages()
                  ? t("common.working")
                  : t("chat.loadEarlier")}
              </Button>
            </div>
          </Show>
          <For each={visibleRows()}>
            {(row, index) => (
              <MessageRow
                row={row}
                index={index}
                view={props.view}
                actions={props.actions}
                stream={rowStream}
              />
            )}
          </For>

          {/* Cards with no recorded cursor or arriving after the latest Message
            finish the stream in order. */}
          <For each={cardsTrailing()}>
            {(item) => (
              <MessageCardSlot
                item={item}
                identity={props.identity}
                status={props.status}
                threadSourceFor={approvalThreadSource}
                onOpenCredential={(request, trigger) => {
                  credentialTrigger = trigger;
                  setOpenCredentialId(request.request);
                }}
              />
            )}
          </For>

          <Show when={props.status.controlRequest()}>
            {(card) => (
              <ControlRequestCard
                botName={props.status.botName()}
                botPicture={chat.team.bot()?.picture ?? undefined}
                waitId={card().request ?? card().run}
                text={card().text}
                accepted={card().accepted}
                pending={chat.session.controlRequestPending()}
                canControl={canControl()}
                localAssistance={localAssistance()}
                readOnly={unavailable()}
                onDecide={(takeControl, assistance) =>
                  chat.session.onControlRequest(card().run, takeControl, assistance)
                }
              />
            )}
          </Show>

          {/* One waiting card at a time: the first that waits, with its place
            among the others and the way to them. */}
          <Show when={props.timeline.current()}>{currentApproval}</Show>

          <Show when={!quietGroupStream() && chat.session.stopped()}>
            {(stopped) => activityRow(stopped, true)}
          </Show>
          <Show when={!quietGroupStream() && props.status.failed()}>
            <CurrentActivity />
          </Show>

          <Show when={blockedOnboarding()}>
            {(blocked) => (
              <Loading fallback={null}>
                <ChatModelOnboarding
                  bot={blocked().bot}
                  readiness={blocked().readiness}
                  account={chat.workspace.account()}
                  privateOwnBot={props.view.privateOwnBot === true}
                  allowPersonalProviders={props.view.allowPersonalProviders === true}
                  personalModelDisabled={props.view.personalModelDisabled === true}
                  hasMessages={true}
                  vendors={chat.workspace.vendors() ?? []}
                  vendorsLoading={chat.workspace.vendorsLoading()}
                  deploymentCredit={props.view.deploymentCredit ?? null}
                  connectionAvailable={props.view.connectionAvailable}
                  hasDeploymentModels={props.view.hasDeploymentModels === true}
                  deploymentModelBlocked={props.view.deploymentModelBlocked === true}
                  quotaBannerShown={props.view.quotaBannerShown === true}
                  billingUrl={chat.workspace.billingUrl() ?? null}
                  billingSupportUrl={props.view.billingSupportUrl ?? null}
                  providerBusy={chat.workspace.providerBusy() === true}
                  providerError={chat.workspace.error()}
                  readFailed={chat.workspace.readFailed()}
                  onRetryWorkspace={chat.workspace.onRetryWorkspace}
                  onRecheckWorkspace={chat.workspace.onRecheckWorkspace}
                  onConnectVendor={chat.workspace.onConnectVendor}
                  onProvider={chat.workspace.onConnectProvider}
                  onPreviewProvider={chat.workspace.onPreviewProvider}
                  onTestProvider={chat.workspace.onTestProvider}
                  onOpenModelsSettings={chat.actions.onOpenModelsSettings}
                />
              </Loading>
            )}
          </Show>

          <Show when={!chat.team.group() && !unavailable() && props.view.justConnected}>
            <p class="chat-onboarding__ready-note" role="status">
              {t("chat.onboarding.readyContinue")}
            </p>
          </Show>
        </Show>

        {/* Rendered once outside the split chronological `<For>` lists so a new
          Message moving a waiting Card from trailing into before-Message never
          unmounts an open secure-form dialog mid-typing. */}
        <Show when={openCredentialId()} keyed>
          {(requestId) => {
            const currentRequest = () =>
              chat.session.credentials().find((item) => item.request === requestId) ?? null;
            return (
              <Show when={currentRequest()}>
                {(request) => {
                  const bot = () => props.identity.botOf(request().bot);
                  return (
                    <CredentialDialog
                      request={request()}
                      botName={bot()?.name ?? props.identity.botNameOf(request().bot)}
                      botPicture={bot()?.picture}
                      entries={chat.session.vaultEntries()}
                      pending={chat.session.answering() === requestId}
                      readOnly={unavailable() || chat.chrome.retiring() === true}
                      restoreFocus={() => {
                        if (credentialTrigger?.isConnected) return credentialTrigger;
                        return (
                          streamEl?.querySelector<HTMLElement>(
                            `article[data-request="${requestId}"] button`,
                          ) ??
                          streamEl?.querySelector<HTMLElement>(
                            `article[data-request="${requestId}"]`,
                          ) ??
                          undefined
                        );
                      }}
                      onClose={() => setOpenCredentialId(null)}
                      onSave={chat.session.onSaveCredential}
                      onGrant={chat.session.onGrantCredential}
                      onDecline={chat.session.onDeclineCredential}
                    />
                  );
                }}
              </Show>
            );
          }}
        </Show>
        {/* A one-pixel end mark at the very end of a Group's stream. One
          IntersectionObserver rooted at the stream watches only this element:
          any row that grows (an image group opening, a chart painting, a
          reply arriving) pushes it out of view, which tells the timeline to
          keep the foot. */}
        <Show when={groupStream()}>
          <div
            class="chat__stream-end"
            aria-hidden="true"
            ref={(element) => {
              streamEndEl = element;
              setStreamEnd(element);
            }}
          />
        </Show>
      </Show>
    </div>
  );

  const waitingApproval = createMemo(() => {
    if (!singleChat()) return null;
    const viewer = chat.workspace.account().id;
    return props.status.waiting().find((card) => approvalNeedsMe(card, viewer)) ?? null;
  });
  const dockedWait = () =>
    props.status.questionWaiting() ||
    props.status.credentialWaiting() ||
    props.status.controlRequest() !== null;
  const oldVoiceWait = () => props.view.voiceActive === true && waitingOnUser(props.status);
  const connectionUncertain = () => chat.session.connectionUncertain?.() === true;
  const backgroundTone = () =>
    connectionUncertain() ? null : backgroundWorkTone(chat.session.background());
  const stopAvailable = () => chat.session.canStopWork() || chat.session.canStop();
  const workStopError = () => chat.session.workStopError() ?? null;
  const otherMemberMainRunning = () =>
    props.view.otherMemberMainRunning === true &&
    workStopError() === null &&
    !oldVoiceWait() &&
    waitingApproval() === null &&
    liveActivities().length === 0 &&
    !stopAvailable() &&
    !dockedWait() &&
    backgroundTone() === null;
  const workTone = () =>
    backgroundTone() ?? (otherMemberMainRunning() ? ("running" as const) : null);
  // Extra live-strip content that must stay visible even while the A5 phone
  // composer owns the one Stop control: multi-work selection, an expanded
  // activity, a stop failure, a waiting Card, or a live voice wait.
  const liveHasExtra = () =>
    workStopError() !== null ||
    waitingApproval() !== null ||
    oldVoiceWait() ||
    dockedWait() ||
    expandedActivityRun() !== null ||
    liveActivities().length > 1 ||
    workTone() !== null;
  // Only work in progress stays above the composer while the reader scrolls.
  // A failure or stop belongs with the Messages, not the next draft.
  const liveShown = () => {
    if (!chat.session.conversationLoaded()) return false;
    if (quietGroupStream()) return false;
    if (props.view.a5Phone === true && props.view.composerStop === true && !liveHasExtra()) {
      return false;
    }
    if (oldVoiceWait()) return true;
    if (waitingApproval() !== null) return true;
    if (liveActivities().length > 0) return true;
    if (chat.session.canStop() && !dockedWait() && !chat.session.queuedOnly()) return true;
    if (dockedWait()) return stopAvailable();
    return workTone() !== null;
  };
  // When the Group stream goes quiet while an Activity card still holds
  // disclosure or focus state, clear that record and hand the keyboard to the
  // root row it belonged to instead of dropping it on the document body.
  function focusQuietGroupAnchor(run: string | null): void {
    const stream = streamEl;
    if (!stream || run === null) return;
    const rows = props.timeline.rows();
    const match =
      rows.find(
        (row) =>
          row.message.author.kind === "bot" &&
          (row.message.run === run || row.message.run_summary?.run === run),
      ) ?? rows.find((row) => row.message.run === run);
    if (!match) return;
    const article = [...stream.querySelectorAll<HTMLElement>("article[data-message]")].find(
      (element) => element.dataset.message === match.message.id,
    );
    if (!article) return;
    const target =
      article.querySelector<HTMLElement>("button.group-thread-root") ??
      article.querySelector<HTMLElement>("button[data-thread-state]") ??
      (article.tabIndex >= 0 ? article : article.querySelector<HTMLElement>("button"));
    target?.focus({ preventScroll: true });
  }
  createEffect(
    () => ({
      quiet: quietGroupStream(),
      expanded: expandedActivityRun(),
      held: heldActivity(),
    }),
    (current) => {
      if (!current.quiet) return;
      const active = typeof document !== "undefined" ? document.activeElement : null;
      const activeArticle = active instanceof Element ? active.closest("article.activity") : null;
      const wasFocused =
        activeArticle !== null &&
        ((streamEl?.contains(activeArticle) ?? false) ||
          (liveEl?.contains(activeArticle) ?? false));
      if (
        current.expanded === null &&
        current.held === null &&
        focusedActivity === null &&
        anchoredRun === null &&
        !wasFocused
      ) {
        return;
      }
      const run = wasFocused
        ? (activeArticle?.getAttribute("data-run") ?? current.expanded ?? null)
        : null;
      lastExpandedSnapshot = null;
      previousActivityRuns = new Set();
      setExpandedActivityRun(null);
      setHeldActivity(null);
      focusedActivity = null;
      anchoredRun = null;
      if (!wasFocused) return;
      queueMicrotask(() => {
        if (!untrack(() => quietGroupStream())) return;
        const current = document.activeElement;
        if (
          current !== null &&
          current !== document.body &&
          current !== document.documentElement &&
          current.isConnected
        ) {
          return;
        }
        focusQuietGroupAnchor(run);
      });
    },
  );
  let hadLiveRow = false;
  let liveHadFocus = false;
  let dismissTimer: number | null = null;
  function onLiveFocusIn(event: FocusEvent) {
    const target = event.target;
    liveHadFocus = target instanceof Node && (liveEl?.contains(target) ?? false);
  }
  function onLivePointerDown(event: PointerEvent) {
    const target = event.target;
    if (!(target instanceof Node) || !(liveEl?.contains(target) ?? false)) {
      liveHadFocus = false;
    }
  }
  if (typeof document !== "undefined") {
    document.addEventListener("focusin", onLiveFocusIn);
    document.addEventListener("pointerdown", onLivePointerDown);
    onCleanup(() => {
      document.removeEventListener("focusin", onLiveFocusIn);
      document.removeEventListener("pointerdown", onLivePointerDown);
    });
  }
  onCleanup(() => {
    if (dismissTimer !== null) window.clearTimeout(dismissTimer);
  });
  createEffect(
    () => liveShown(),
    (shown) => {
      if (shown) {
        hadLiveRow = true;
        if (dismissTimer !== null) {
          window.clearTimeout(dismissTimer);
          dismissTimer = null;
        }
        return;
      }
      if (!hadLiveRow) return;
      hadLiveRow = false;
      const wasFocused = liveHadFocus || (liveEl?.contains(document.activeElement) ?? false);
      liveHadFocus = false;
      if (!wasFocused) return;
      if (dismissTimer !== null) window.clearTimeout(dismissTimer);
      dismissTimer = window.setTimeout(() => {
        dismissTimer = null;
        if (liveShown()) return;
        const active = document.activeElement;
        if (active === null || active === document.body || !active.isConnected) {
          props.view.onWorkRowDismissed?.();
        }
      }, 0);
    },
  );
  function jumpToApproval(): void {
    const card = waitingApproval();
    if (card === null) return;
    const id = card.approval;
    const find = () =>
      [...(streamEl?.querySelectorAll<HTMLElement>("[data-wait-card]") ?? [])].find(
        (element) => element.dataset.waitCard === id,
      ) ??
      [...document.querySelectorAll<HTMLElement>("[data-wait-card]")].find(
        (element) => element.dataset.waitCard === id,
      ) ??
      null;
    const focus = (): boolean => {
      const target = find();
      if (target === null) return false;
      target.scrollIntoView?.({ block: "center", inline: "nearest" });
      target.focus({ preventScroll: true });
      return true;
    };
    if (focus()) return;
    const index = props.status.waiting().findIndex((entry) => entry.approval === id);
    if (index !== -1) props.timeline.show(index);
    queueMicrotask(() => {
      if (!focus()) window.setTimeout(focus, 25);
    });
  }
  // Only a Group keeps its foot by content height. One end mark at the
  // end of its stream is watched by one IntersectionObserver rooted at the
  // stream: any row that grows - an image group opening, a chart painting, a
  // reply or its count arriving, the composer resizing the stream - pushes
  // the mark out of view and asks the timeline to bring the foot back. No row
  // is observed, no subtree mutation is watched, and a reader who scrolled up
  // is left where they are. The single Chat watches nothing at all.
  createEffect(
    () => {
      if (!groupStream()) return "clear" as const;
      if (typeof IntersectionObserver !== "function") return null;
      const stream = streamElement();
      const end = streamEnd();
      return stream && end ? { stream, end, conversation: chat.session.conversationId() } : null;
    },
    (target) => {
      if (target === "clear") {
        streamEndEl = undefined;
        setStreamEnd(undefined);
        return;
      }
      if (!target) return;
      groupFootScrollTop = null;
      groupLastScrollTop = target.stream.scrollTop;
      groupProgrammaticTarget = null;
      pinStreamEnd(0);
      const observer = new IntersectionObserver(
        () => {
          const stream = target.stream;
          const foot = stream.scrollHeight - stream.clientHeight;
          const top = stream.scrollTop;
          const gap = foot - top;
          if (gap <= 1) {
            // The reader is at the foot: the new foot becomes the reference.
            groupFootScrollTop = foot;
            groupLastScrollTop = top;
            return;
          }
          const reference = groupFootScrollTop;
          // The initial off-screen state is the timeline's own landing to
          // handle; only a reader known to be near the foot asks to follow.
          if (reference === null) return;
          const above = reference - top;
          // A reader a full band above the foot keeps their place. A shorter
          // move stays inside the band: if the foot also moved below the
          // reader, content grew and the timeline follows it.
          if (above >= GROUP_FOOT_TOLERANCE) return;
          if (gap <= above + 1) return;
          untrack(() => followGroupFoot(stream));
        },
        { root: target.stream, threshold: 0 },
      );
      observer.observe(target.end);
      return () => {
        observer.disconnect();
        groupFootScrollTop = null;
        groupLastScrollTop = null;
        groupProgrammaticTarget = null;
        pinStreamEnd(0);
      };
    },
  );
  // The observer holds the mark while it is mounted; release the signal on
  // unmount so no detached element stays referenced.
  onCleanup(() => {
    streamEndEl = undefined;
    setStreamEnd(undefined);
  });
  return (
    <>
      <Stream />
      <WindowPreviewLightbox />
      <Show when={props.inlineReturns !== false && props.timeline.returnsEnabled()}>
        <TimelineReturns timeline={props.timeline} />
      </Show>
      <Show when={liveShown()}>
        <div class="chat__live" data-chat-live ref={(element) => (liveEl = element)}>
          <Show
            when={singleChat()}
            fallback={
              <>
                <For each={liveActivities()} keyed={(entry) => entry.run}>
                  {(entry) => (
                    <Show when={liveActivities().length === 1} fallback={activityRow(entry)}>
                      <div class="chat__jobline chat__jobline--activity">
                        {activityRow(entry, false, true)}
                        <Show when={chat.session.canStop()}>
                          <JobStop
                            status={props.status}
                            composerStop={props.view.composerStop}
                            thread={false}
                          />
                        </Show>
                      </div>
                    </Show>
                  )}
                </For>
                <Show when={liveActivities().length !== 1 && chat.session.canStop()}>
                  <div class="chat__jobline chat__jobline--stop-only" data-jobline="stop">
                    <JobStop
                      status={props.status}
                      composerStop={props.view.composerStop}
                      thread={false}
                      pipe={false}
                    />
                  </div>
                </Show>
              </>
            }
          >
            <Show when={workStopError()}>
              {(error) => (
                <WorkStopAlert error={error()} onRetry={() => chat.session.onRetryWorkStop()} />
              )}
            </Show>
            <Show
              when={oldVoiceWait()}
              fallback={
                <Show
                  when={waitingApproval() !== null}
                  fallback={
                    <Show
                      when={liveActivities().length > 0}
                      fallback={
                        <Show
                          when={
                            chat.session.canStop() && !dockedWait() && !chat.session.queuedOnly()
                          }
                          fallback={
                            <Show
                              when={dockedWait()}
                              fallback={
                                <Show when={workTone()}>
                                  {(tone) => (
                                    <BackgroundWorkJobline
                                      tone={tone()}
                                      thread={isThread()}
                                      composerStop={props.view.composerStop}
                                    />
                                  )}
                                </Show>
                              }
                            >
                              <Show when={stopAvailable()}>
                                <StopOnlyJobline
                                  thread={isThread()}
                                  composerStop={props.view.composerStop}
                                />
                              </Show>
                            </Show>
                          }
                        >
                          <WorkJobline
                            status={props.status}
                            voiceActive={props.view.voiceActive}
                            composerStop={props.view.composerStop}
                            thread={isThread()}
                            paused={connectionUncertain()}
                          />
                        </Show>
                      }
                    >
                      <For each={liveActivities()} keyed={(entry) => entry.run}>
                        {(entry) => (
                          <div class="chat__jobline chat__jobline--activity">
                            {activityRow(entry, false, true)}
                            <JobStop
                              status={props.status}
                              composerStop={props.view.composerStop}
                              thread={isThread()}
                            />
                          </div>
                        )}
                      </For>
                    </Show>
                  }
                >
                  <ApprovalWaitJobline
                    thread={isThread()}
                    composerStop={props.view.composerStop}
                    onJump={jumpToApproval}
                  />
                </Show>
              }
            >
              <WaitJobline
                status={props.status}
                voiceActive={props.view.voiceActive}
                composerStop={props.view.composerStop}
                thread={isThread()}
              />
            </Show>
          </Show>
        </div>
      </Show>
    </>
  );
}
