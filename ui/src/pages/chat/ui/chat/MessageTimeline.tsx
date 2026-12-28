import type { JSX } from "@solidjs/web";
import type { Accessor } from "solid-js";
import {
  createEffect,
  createMemo,
  createSignal,
  For,
  Loading,
  lazy,
  Match,
  onCleanup,
  Show,
  Switch,
  untrack,
} from "solid-js";
import { BotAvatar, type BotAvatarChatCue, MemberPictures } from "@/entities/bot";
import { canReadRun } from "@/pages/chat/model/runAccess";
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
  TaskView,
  ThreadSummary,
  UnreadThreadSummary,
  VaultRequest,
} from "@/shared/api";
import { localSpacePage } from "@/shared/desktop";
import { locale, t } from "@/shared/i18n";
import {
  cardPlainText,
  createFoldController,
  type FoldController,
  isAudienceApproval,
  type MessageDocumentGroup,
} from "@/shared/lib/chat";
import { isSoloOwnerGroup } from "@/shared/lib/domain";
import {
  budgetFailureCopy,
  failureCodeOf,
  failureKey,
  failureLooksLikeQueueExhausted,
  isTransientRunFailure,
  quotaFailureKey,
  quotaFailureOf,
} from "@/shared/lib/errors";
import { channelsEnabled } from "@/shared/lib/flags";
import { dayLabel, escapeControls, isToday, plainPreview, timeOfDay } from "@/shared/lib/format";
import {
  type AudioPlaybackController,
  createMediaQuery,
  isContextMenuKey,
  NARROW_QUERY,
  shouldYieldToNativeContextMenu,
} from "@/shared/lib/interaction";
import type { BotModelReadiness } from "@/shared/lib/models";
import type { ActionTarget } from "@/shared/lib/navigation";
import { compareSeq } from "@/shared/lib/primitives";
import Avatar from "@/shared/ui/Avatar";
import Button from "@/shared/ui/Button";
import { CardPlaceholder } from "@/shared/ui/CardPlaceholder";
import Icon, { type IconName } from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import Markdown, { markdownToClipboard } from "@/shared/ui/Markdown";
import Spinner from "@/shared/ui/Spinner";
import Tooltip, { TooltipPopover, useTooltip } from "@/shared/ui/Tooltip";
import {
  ACTION_CARD_KIND,
  ActionBarCard,
  ApprovalCard,
  ControlRequestCard,
  CredentialCard,
  CredentialDialog,
  GroupApprovalCard,
  INVITATION_CARD_KIND,
  InvitationCard,
  QuestionCard,
  TASK_CARD_KIND,
  TaskRefCard,
  type TaskRefCardReference,
} from "@/widgets/answer-cards";
import MessageFiles from "@/widgets/message-files";
import { PageCard } from "@/widgets/page-viewer";
import { VIEW_CARD_KIND, ViewCard } from "@/widgets/view-card";
import { InlineWidgetCard, WIDGET_CARD_KIND } from "@/widgets/widget-card";
import { appContextKey } from "../../model/appContext";
import {
  BOT_TEMPLATE_CARD_KIND,
  botTemplateCardReference,
  deriveBotTemplateCardState,
  latestDraftTemplateMessageId,
} from "../../model/botTemplate";
import { cardFile } from "../../model/cards";
import { type ChatQuote, readChatQuote } from "../../model/chatQuote";
import { computerCanControl } from "../../model/computer";
import { isRequestClosed } from "../../model/credentials";
import { canPostGroup } from "../../model/groupAuthority";
import { messageFiles } from "../../model/messages";
import { parseScreenContextMessage } from "../../model/screenContext";
import {
  deriveSkillSaveCards,
  SKILL_SAVE_CARD_KIND,
  type SkillSaveCardView,
} from "../../model/skillSave";
import ActivityCard from "../ActivityCard";
import AppCard from "../AppCard";
import TaskCard from "../TaskCard";
import BotTemplateCard from "./BotTemplateCard";
import CreatedBotCard from "./CreatedBotCard";

const ChatModelOnboarding = lazy(() => import("./ChatModelOnboarding"));

import { groupDocumentMessages } from "./fileGroups";
import GroupMentionText from "./GroupMentionText";
import type { ChatIdentity } from "./identity";
import MessageBubbleMenu from "./MessageBubbleMenu";
import {
  createMessageActionsController,
  MessageActions,
  messageBubbleMenuItems,
} from "./messageActions";
import type { ChatViewProps } from "./props";
import QuoteSelection from "./QuoteSelection";
import { startsAuthorRun, startsDay, startsTimeGroup } from "./rows";
import SkillSaveCard from "./SkillSaveCard";
import type { ChatStatusView } from "./status";
import {
  liveSuggestionsFrom,
  STATIC_SUGGESTION_KEYS,
  suggestionIcon,
  templateSuggestionsFrom,
} from "./suggestions";
import type { MessageTimelineController } from "./useMessageTimeline";

export { MessageActions } from "./messageActions";

type MessageTimelineProps = Pick<
  ChatViewProps,
  | "account"
  | "computer"
  | "computers"
  | "localComputerId"
  | "conversationLoaded"
  | "hasEarlierMessages"
  | "loadingEarlierMessages"
  | "onLoadEarlierMessages"
  | "groups"
  | "boards"
  | "bot"
  | "skippedTemplatePlugins"
  | "chat"
  | "mobile"
  | "group"
  | "bots"
  | "users"
  | "commands"
  | "pageEvents"
  | "files"
  | "approvalSeqs"
  | "credentials"
  | "credentialSeqs"
  | "vaultEntries"
  | "questions"
  | "groupApprovals"
  | "answerableQuestions"
  | "messages"
  | "detachedMessageIds"
  | "decidingQuestion"
  | "answering"
  | "deciding"
  | "activity"
  | "activities"
  | "stopped"
  | "controlRequestPending"
  | "retiring"
  | "onControlRequest"
  | "onSaveCredential"
  | "onGrantCredential"
  | "onDeclineCredential"
  | "onDecide"
  | "onDecideQuestion"
  | "onAllowAll"
  | "onSend"
  | "submitting"
  | "busy"
  | "draft"
  | "onCreatedBot"
  | "onOpenTemplateCard"
  | "onRefreshConversation"
  | "publicPagesEnabled"
  | "templateLinkOf"
  | "onOpenRun"
  | "onOpenPlan"
  | "onOpenPlugins"
  | "onOpenModelsSettings"
  | "onOpenBotComputerSettings"
  | "onOpenComputers"
  | "onOpenApprovalsSettings"
  | "featureFlags"
  | "onOpenChannels"
  | "vendors"
  | "providerBusy"
  | "error"
  | "readFailed"
  | "vendorsLoading"
  | "billingUrl"
  | "onRetryWorkspace"
  | "onRecheckWorkspace"
  | "onConnectVendor"
  | "onConnectProvider"
  | "onPreviewProvider"
  | "onTestProvider"
  | "conversationId"
  | "canStop"
  | "stopping"
  | "onStop"
  | "waitingRun"
> & {
  identity: ChatIdentity;
  status: ChatStatusView;
  timeline: MessageTimelineController;
  // The caller derives the empty Chat's onboarding so the header, composer,
  // and this stream read one state.
  emptyOnboarding?: { bot: Bot; readiness: Exclude<BotModelReadiness, "ready"> } | null;
  /* The phone Thread shows its plain-text root in the origin bar above the
     stream, so an empty reply list needs no empty-Chat placeholder. */
  hideEmpty?: boolean;
  thread?: string;
  modelReadiness?: BotModelReadiness;
  // The live conversation owns the composer: the single Chat's jobline keeps
  // Stop and opens Run details without repeating the Dock's state words.
  voiceActive?: boolean;
  // The composer's end control currently owns Stop, so the single Chat's
  // jobline keeps no second Stop control.
  composerStop?: boolean;
  // Whether the page has read the Space's Model list. Suggestions wait for
  // it: the empty Chat must not spend a Model call before it knows one exists.
  modelsLoaded?: boolean;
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
  hasDeploymentModels?: boolean;
  deploymentModelBlocked?: boolean;
  quotaBannerShown?: boolean;
  privateOwnBot?: boolean;
  allowPersonalProviders?: boolean;
  personalModelDisabled?: boolean;
  canSwitchModel?: boolean;
  onOpenPage: (page: string) => void;
  onSuggest?: (text: string) => void;
  onPrompt?: (text: string) => void;
  onQuoteSelection?: (quote: ChatQuote) => void;
  onReply: (message: Message) => void;
  hideReply?: boolean;
  onOpenThread?: (thread: string, focus?: boolean) => void;
  threadSummaries?: ThreadSummary[];
  tasks?: TaskView[];
  titles?: Record<string, string>;
  onPromoteTask?: (root: Message) => void;
  canTrackFromChat?: boolean;
  onEditTask?: (task: TaskView, options?: { thenSetReady?: boolean }) => void;
  onTaskChanged?: () => void;
  threadDrafts?: Record<string, string>;
  activeThread?: string | null;
  // Unread relevant Threads inside this Group, keyed by Thread root id.
  unreadThreads?: Record<string, UnreadThreadSummary>;
  // Threads in this Group currently waiting on the signed-in User.
  waitingThreadIds?: ReadonlySet<string>;
  // Snapshot of the read cursor when this Conversation or Thread opened.
  // Renders one "New since last visit" divider directly above the first
  // non-self Message newer than this cursor.
  unreadAfterSeq?: string | null;
  peopleEvents?: number;
  onOpenAction?: (target: ActionTarget) => Promise<string | null> | string | null;
  onOpenTaskRef?: (reference: TaskRefCardReference) => Promise<string | null> | string | null;
  // Optional live Task lookup so embedded `task_ref` Cards update live on Task events.
  liveTaskOf?: (taskId: string) => TaskView | null | undefined;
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
  /** Optional one-shot vermilion cue for an eligible empty Primary Bot hero. */
  emptyAvatarCue?: BotAvatarChatCue | null;
};

type GroupAvatar =
  { kind: "bot"; name: string; picture?: BotPicture | null } | { kind: "user"; name: string };

// `useMessageTimeline.onScroll` keeps following while the foot gap is at most
// 24px. The Group end mark uses that same 24px band: it stays visible until
// the gap reaches 24px, and a reader a full 24px above the foot is not pulled
// back. A shorter move stays inside the band, so content growth still follows.
const GROUP_FOOT_TOLERANCE = 24;

// The complete conversation stream: Message identity and grouping, inline
// Cards, waiting and ended approvals, takeover and credential requests, and Run
// activity. It owns no page state; the timeline controller owns the row and
// scroll bookkeeping shared with the header and composer.
function TimelineTooltipButton(props: {
  class: string;
  label: string;
  "data-chat-return"?: string;
  "data-chat-return-state"?: string;
  onClick: (event: MouseEvent & { currentTarget: HTMLButtonElement }) => void;
  children: JSX.Element;
}) {
  const [anchor, setAnchor] = createSignal<HTMLButtonElement>();
  const tip = useTooltip({
    content: () => props.label,
    anchor,
    describe: () => false,
    keyboardFocusOnly: true,
  });

  return (
    <>
      <button
        ref={setAnchor}
        class={props.class}
        type="button"
        data-chat-return={props["data-chat-return"]}
        data-chat-return-state={props["data-chat-return-state"]}
        aria-label={props.label}
        onMouseEnter={tip.onMouseEnter}
        onMouseLeave={tip.onMouseLeave}
        onPointerDown={tip.onPointerDown}
        onFocus={tip.onFocusIn}
        onBlur={tip.onFocusOut}
        onClick={props.onClick}
      >
        {props.children}
      </button>
      <TooltipPopover
        anchor={anchor()}
        open={tip.open()}
        tooltipId={tip.tooltipId}
        content={props.label}
        onClose={tip.hide}
      />
    </>
  );
}

export default function MessageTimeline(props: MessageTimelineProps) {
  const compactActions = createMediaQuery(`${NARROW_QUERY}, (hover: none), (pointer: coarse)`);
  const unavailable = () => props.chat?.bot_usable === false;
  const sharedBotOwnerName = createMemo(() => {
    const owner = props.bot?.owner;
    if (!owner || owner === props.account.id) return "";
    return props.users.find((known) => known.id === owner)?.display_name?.trim() ?? "";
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
  const visibleRows = createMemo(() => {
    const views = skillSaveCards();
    return props.timeline.rows().filter((row) => views.get(row.message.id)?.hidden !== true);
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
    const after = props.unreadAfterSeq;
    if (!after) return null;
    for (const row of visibleRows()) {
      const msg = row.message;
      if (msg.seq === "optimistic") continue;
      if (msg.author.kind === "user" && msg.author.id === props.account.id) continue;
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
    if (props.publicPagesEnabled !== true || message.author.kind !== "bot") {
      return { owned: false, link: undefined };
    }
    const botId = message.author.id;
    const bot =
      props.bots?.find((known) => known.id === botId) ??
      (props.bot?.id === botId ? props.bot : undefined);
    const owned = bot !== undefined && bot.owner === props.account.id && bot.primary !== true;
    return { owned, link: owned ? props.templateLinkOf?.(botId) : undefined };
  }

  function templateCardState(message: Message, card: Card) {
    const reference = botTemplateCardReference(card);
    if (reference === null) return { status: "draft" as const, action: "download" as const };
    const { owned, link } = templateLinkStateFor(message);
    return deriveBotTemplateCardState({
      reference,
      latest: latestDraftTemplateMessage() === message.id,
      publicPagesEnabled: props.publicPagesEnabled === true,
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
    () => props.draft !== "",
    (hasDraft) => {
      if (hasDraft) draftTouched = true;
    },
  );
  // An imported Bot's own starter prompts are local Bot data: they need no
  // Model, no Model list, and no command, and they show at once in an empty
  // Chat whose draft is untouched. A Bot without starter prompts keeps the
  // static fallback and the Model's suggestions path.
  const localSuggestions = () => templateSuggestionsFrom(props.bot?.starter_prompts);
  // The effect's source is one stable primitive string, so a Bot or Chat
  // reference refresh or a WS reconnect with the same answer never re-runs
  // the body: the live suggestions stay put, the draft is untouched, and no
  // second Model call leaves.
  const suggestionKey = () => {
    const botId = props.bot?.id ?? "";
    const conversation = props.conversationId ?? "";
    const language = locale();
    // Reading the hello revision makes the effect re-evaluate once the
    // connection greets; the capability answer then waits for a Space at
    // protocol 40.
    props.commands.connectionRevision?.();
    const compatible = props.commands.supportsChatSuggestions?.() ?? true;
    const modelReady = props.modelReadiness === undefined || props.modelReadiness === "ready";
    const modelsLoaded = props.modelsLoaded ?? true;
    const template = localSuggestions() !== null;
    const blocked =
      props.group != null ||
      unavailable() ||
      !modelReady ||
      !modelsLoaded ||
      !compatible ||
      untrack(() => !props.onSuggest);
    const empty = props.conversationLoaded && untrack(() => props.messages.length === 0);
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
    draftTouched = untrack(() => props.draft !== "");
    const request = ++suggestionsRequest;
    rememberSuggestionFocus();
    setLiveSuggestions(null);
    restoreSuggestionFocus();
    // Sweeping the old live answer is enough for a template Bot: its own
    // starter prompts are already at hand and no Model call may leave.
    if (template) return;
    // An empty Chat that already holds a draft, or a Model list that is not
    // loaded yet, would spend a Model call nobody can see: skip it.
    if (!botId || !conversation || blocked || !empty || untrack(() => props.draft !== "")) return;
    const requested = language.startsWith("zh") ? "zh" : "en";
    void props.commands
      .command("chat_suggestions", { bot: botId, locale: requested })
      .then((answer) => {
        if (
          request !== suggestionsRequest ||
          draftTouched ||
          props.draft !== "" ||
          props.messages.length > 0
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
    computerCanControl(props.computer, props.bot, props.account.id, props.localComputerId);
  // The Chat's Home Computer is this machine. The unpaired Local Space record
  // has no shell id yet, so its `space` flag identifies it.
  const thisComputerId = () =>
    props.computer?.kind === "local" &&
    localSpacePage() &&
    ((props.localComputerId != null && props.computer.id === props.localComputerId) ||
      props.computer.space === true)
      ? props.computer.id
      : null;
  const thisComputerOffline = () => thisComputerId() !== null && props.computer?.online === false;
  // A private Group whose only human member is the reader shares a Chat's
  // trust: the Bot's owner may make a lasting answer there.
  const soloGroup = () => props.group != null && isSoloOwnerGroup(props.group, props.account.id);
  // The owner of the target Computer may answer its first-use card with
  // "allow all my Bots", even when the conversation is shared.
  const machineOwnerFirstUse = (card: Approval) =>
    card.reason === "first_use_local" &&
    (props.computers ?? []).some(
      (computer) => computer.id === card.computer && computer.owner === props.account.id,
    );
  const summaries = createMemo(
    () => new Map((props.threadSummaries ?? []).map((summary) => [summary.thread.id, summary])),
  );
  // The Run -> Thread lookup the Group already carries. A pending Question or
  // Approval belongs to a Thread only when this proves the Thread it waits in;
  // an item that cannot be placed never marks a row.
  const activeRunThreads = createMemo(() => {
    const map = new Map<string, string>();
    for (const run of props.group?.active_runs ?? []) {
      if (run.thread_id) map.set(run.run, run.thread_id);
    }
    return map;
  });
  // Each Group topic whose decision waits on this reader, keyed by root id.
  const waitingByThread = createMemo(() => {
    const map = new Map<string, { prompt: string; bot: string | null }>();
    if (!props.group) return map;
    const rootOfMessage = new Map<string, string>();
    for (const message of props.messages) {
      rootOfMessage.set(
        message.id,
        message.thread_id && message.thread_id !== message.id ? message.thread_id : message.id,
      );
    }
    const runThreads = activeRunThreads();
    const questions = Object.values(props.questions)
      .filter(
        (question) =>
          question.acting === props.account.id &&
          question.decision == null &&
          !question.expired &&
          !question.closed,
      )
      .sort((left, right) => compareSeq(left.seq, right.seq));
    for (const question of questions) {
      const thread = rootOfMessage.get(question.message) ?? runThreads.get(question.run);
      if (!thread || map.has(thread)) continue;
      map.set(thread, { prompt: question.input?.text?.trim() ?? "", bot: question.bot });
    }
    for (const approval of props.groupApprovals ?? []) {
      if (approval.decided === true || approval.decided === false || approval.expired === true) {
        continue;
      }
      const waitingOn =
        "waiting_on" in approval && typeof approval.waiting_on === "string"
          ? approval.waiting_on
          : "acting" in approval && typeof approval.acting === "string"
            ? approval.acting
            : null;
      if (waitingOn !== props.account.id) continue;
      const explicit =
        "thread" in approval && typeof approval.thread === "string" && approval.thread !== ""
          ? approval.thread
          : null;
      const thread = explicit ?? ("run" in approval ? runThreads.get(approval.run) : undefined);
      if (!thread || map.has(thread)) continue;
      const summaryText =
        "summary" in approval && typeof approval.summary === "string"
          ? approval.summary.trim()
          : "";
      map.set(thread, { prompt: summaryText, bot: approval.bot });
    }
    for (const request of props.credentials ?? []) {
      if (isRequestClosed(request)) continue;
      const thread = request.thread || runThreads.get(request.run);
      if (!thread || map.has(thread)) continue;
      map.set(thread, {
        prompt: (request.label || request.purpose || "").trim(),
        bot: request.bot,
      });
    }
    return map;
  });
  // Only the Group's main Stream carries the outside-avatar reading layout.
  // A Thread keeps the timeline it already owns, and a one-to-one Chat keeps
  // its header identity and aligned bubbles.
  const groupStream = createMemo(() => props.group != null && !props.thread);
  // The v7 phone composition (<=900px) changes only the Group stream's
  // geometry; the wide desktop layout keeps its author line, outside portraits,
  // hover actions, and thread summary.
  const groupPhone = createMediaQuery("(max-width: 900px)");
  // On a phone, a light tap opens the bottom action sheet: in a Thread, and on
  // the Group main Stream where a fresh 0-reply topic has no other touch entry
  // point. The native long press still belongs to text selection.
  const phoneBubbleSheet = () =>
    Boolean(props.group) && (props.thread !== undefined ? props.mobile === true : groupPhone());
  const replyLabel = (count: number) =>
    count > 0
      ? t(count === 1 ? "group.threads.reply.one" : "group.threads.reply.other", { count })
      : t("group.threads.draft");
  const knownBot = (id: string) =>
    props.identity.botOf(id) ?? (props.bot?.id === id ? props.bot : null);
  const knownUser = (id: string) =>
    id === props.account.id
      ? { display_name: props.account.display_name }
      : (props.users.find((known) => known.id === id) ?? null);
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
  function GroupAvatarFace(avatarProps: { avatar: GroupAvatar }) {
    return (
      <Show
        when={avatarProps.avatar.kind === "bot" ? avatarProps.avatar : null}
        fallback={<Avatar name={avatarProps.avatar.name} />}
      >
        {(bot) => <BotAvatar name={bot().name} picture={bot().picture} size="md" />}
      </Show>
    );
  }
  // Only ids the wire recorded and the Space still resolves name a Bot
  // mention; the renderer matches the exact literal `@name` token.
  const groupMentionBots = (message: Message) =>
    (message.mentions ?? []).flatMap((id) => {
      const bot = props.identity.botOf(id);
      return bot ? [{ name: bot.name, picture: bot.picture }] : [];
    });

  function endedApproval(approval: GroupApproval) {
    const bot = () => props.identity.botOf(approval.bot);
    const draftEditable = () => {
      // Read the hello revision so a reconnect re-evaluates the protocol gate.
      props.commands.connectionRevision?.();
      return props.commands.supportsOutgoingDraftEdits?.() ?? false;
    };
    return (
      <Show
        when={isAudienceApproval(approval) ? (approval as ApprovalAudienceView) : null}
        fallback={
          <ApprovalCard
            approval={approval as Approval}
            computer={props.computer}
            computers={props.computers}
            homeComputer={props.bot?.computer ?? null}
            botName={bot()?.name ?? props.status.botName()}
            botPicture={bot()?.picture ?? props.bot?.picture ?? undefined}
            group={!soloGroup() && !!props.group}
            pending={false}
            readOnly={unavailable()}
            draftEditable={draftEditable()}
            onOpenApprovalsSettings={props.onOpenApprovalsSettings}
            onDecide={props.onDecide}
          />
        }
      >
        {(card) => (
          <GroupApprovalCard
            approval={card()}
            botName={bot()?.name ?? t("group.member")}
            botPicture={bot()?.picture ?? undefined}
            waitingName={props.identity.userNameOf(card().waiting_on)}
            draftEditable={draftEditable()}
          />
        )}
      </Show>
    );
  }

  const [openCredentialId, setOpenCredentialId] = createSignal<string | null>(null);
  const [ephemeralSubmitted, setEphemeralSubmitted] = createSignal<Record<string, boolean>>({});
  // One Message bubble's context menu at a time, owned here so opening another
  // bubble closes the first. The anchor is a focusable control inside the same
  // Message: the bubble itself is a plain div, and the menu returns the
  // keyboard to a real control (and to the same Modal's focus owner).
  const [bubbleMenu, setBubbleMenu] = createSignal<{
    messageId: string;
    anchor: HTMLElement;
    point: { x: number; y: number } | null;
    sheet: boolean;
  } | null>(null);
  createEffect(
    () => `${props.conversationId}|${props.retiring === true ? "1" : "0"}`,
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
    if (phoneBubbleSheet()) {
      return article?.querySelector<HTMLElement>(".chat__bubble-sheet-trigger") ?? bubble;
    }
    return article?.querySelector<HTMLElement>(".chat__message-menu, .chat__turn-copy") ?? bubble;
  }
  let streamEl: HTMLDivElement | undefined;
  const [streamElement, setStreamElement] = createSignal<HTMLDivElement | undefined>();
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
  let liveEl: HTMLDivElement | undefined;
  let credentialTrigger: HTMLButtonElement | undefined;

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
      return id !== null && !props.credentials.some((item) => item.request === id);
    },
    (missing) => {
      if (missing) setOpenCredentialId(null);
    },
  );

  function credentialCard(request: VaultRequest) {
    // A Group request may come from any member Bot, so the Card names
    // the Bot the request belongs to rather than the Chat's own.
    const bot = () => props.identity.botOf(request.bot);
    return (
      <CredentialCard
        request={request}
        botName={bot()?.name ?? props.identity.botNameOf(request.bot)}
        botPicture={bot()?.picture}
        group={!!props.group}
        entries={props.vaultEntries}
        pending={props.answering === request.request}
        readOnly={unavailable() || props.retiring === true}
        submittedEphemeral={ephemeralSubmitted()[request.request] === true}
        onOpen={(trigger) => {
          credentialTrigger = trigger;
          setOpenCredentialId(request.request);
        }}
        onSave={props.onSaveCredential}
        onGrant={props.onGrantCredential}
        onDecline={props.onDeclineCredential}
      />
    );
  }

  type TimelineCard = GroupApproval | VaultRequest;

  function isCredentialRequest(item: TimelineCard): item is VaultRequest {
    return "request" in item;
  }

  function renderTimelineCard(item: TimelineCard) {
    return (
      <Show when={isCredentialRequest(item)} fallback={endedApproval(item as GroupApproval)}>
        {credentialCard(item as VaultRequest)}
      </Show>
    );
  }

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
      isAudienceApproval(card) ? undefined : (props.approvalSeqs?.[card.approval] ?? card.seq);
    for (const card of props.status.ended()) {
      const seq = approvalSeqOf(card);
      if (seq === undefined || seq === "") {
        trailingApprovals.push(card);
        continue;
      }
      ordered.push({ item: card, seq });
    }
    for (const card of props.credentials) {
      const seq = props.credentialSeqs?.[card.request] ?? card.seq;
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
      props.commands.connectionRevision?.();
      return props.commands.supportsOutgoingDraftEdits?.() ?? false;
    };
    return (
      <Show
        when={isAudienceApproval(approval()) ? (approval() as ApprovalAudienceView) : null}
        fallback={
          <ApprovalCard
            approval={approval() as Approval}
            computer={props.computer}
            computers={props.computers}
            homeComputer={props.bot?.computer ?? null}
            botName={bot()?.name ?? props.status.botName()}
            botPicture={bot()?.picture ?? props.bot?.picture ?? undefined}
            canLasting={
              soloGroup() ||
              (!props.group && (props.bot === null || props.bot.owner === props.account.id))
            }
            group={!soloGroup() && !!props.group}
            machineOwnerFirstUse={machineOwnerFirstUse(approval() as Approval)}
            allowAllOffered={
              (soloGroup() || !props.group) &&
              props.status
                .waiting()
                .every(
                  (card) =>
                    (!("reason" in card) || card.reason !== "cross_computer_pivot") &&
                    !("outgoing_draft" in card && card.outgoing_draft != null),
                )
            }
            pending={props.deciding === approval().approval}
            readOnly={unavailable()}
            draftEditable={draftEditable()}
            onOpenApprovalsSettings={props.onOpenApprovalsSettings}
            stack={props.status.waiting()}
            position={props.timeline.position()}
            onDecide={props.onDecide}
            onNavigate={(step) => props.timeline.show(step)}
            onAllowAll={
              props.group && !soloGroup()
                ? undefined
                : () =>
                    props.onAllowAll(
                      props.status
                        .waiting()
                        .filter(
                          (card): card is Approval =>
                            !isAudienceApproval(card) &&
                            (card.outgoing_draft === undefined || card.outgoing_draft === null),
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
            waitingName={props.identity.userNameOf(card().waiting_on)}
            position={props.timeline.position()}
            total={props.status.waiting().length}
            onNavigate={(step) => props.timeline.show(step)}
            canAnswer={card().can_answer && canPostGroup(props.group, props.account)}
            pending={props.deciding === card().approval}
            draftEditable={draftEditable()}
            onDecide={(approval, allow, outgoingDraft) =>
              props.onDecide(approval, allow, false, outgoingDraft)
            }
          />
        )}
      </Show>
    );
  }

  const activities = createMemo(() => {
    if (props.group) return props.activities ?? [];
    return props.activity ? [props.activity] : [];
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
    () => props.conversationId,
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
      for (const message of props.messages) {
        if (message.author.kind === "user" && message.author.id === props.account.id) {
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
      stoppedRun: props.stopped?.run ?? null,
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
  const foldController = () => props.fold ?? localFoldController;

  // Document groups for the single Chat: consecutive ordinary documents inside
  // one Message, and pure-document Bot Messages from one Run continuing that
  // group only when no time group, Card, activity row, compaction mark, or
  // deep-link history gap separates them.
  const documentGroups = createMemo<{
    groups: MessageDocumentGroup[];
    byMessage: Map<string, MessageDocumentGroup[]>;
  }>(() => {
    if (props.group) return { groups: [], byMessage: new Map() };
    const rows = props.timeline.rows();
    const messages = rows.map((row) => row.message);
    const detached = new Set(props.detachedMessageIds ?? []);
    const currentLocale = locale();
    const items = messages.map((message, index) => {
      const before = index > 0 ? messages[index - 1] : undefined;
      const breakBefore =
        !before ||
        startsTimeGroup(before, message, currentLocale) ||
        cardsBefore(index).length > 0 ||
        (heldAnchorId() === message.id && anchoredHeld() !== null) ||
        before.compacted === true ||
        // A deep-linked Message prepended ahead of the loaded page cannot
        // prove continuity with what follows it for this Conversation.
        detached.has(before.id);
      return { message, fileIds: messageFiles(message), breakBefore };
    });
    return groupDocumentMessages(items, props.files, props.conversationId);
  });

  // When loading an earlier page extends a document group backward, its key
  // moves from the old first Message to the earlier one. Move the remembered
  // open/auto state to the new identity before a reader's manual choice could
  // be misread as an automatic opening of the active row.
  createEffect(
    () => {
      if (props.group) return [];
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
    !props.group &&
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
    const bot = () => (props.group ? props.identity.botOf(activity().bot ?? "") : props.bot);
    const homeId = () => bot()?.computer ?? null;
    const run = () => activity().run;
    // A truncated reply keeps its generated text as the Run's Bot Message. A
    // Run with no generated text leaves its failure sentence there instead, so
    // that sentence must not count as kept content for the activity card.
    const hasReply = (runId: string) =>
      props.messages.some(
        (message) =>
          message.author.kind === "bot" &&
          (message.run === runId || message.run_summary?.run === runId) &&
          message.text !== activity().error,
      );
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
        computers={props.computers}
        viewerId={props.account.id}
        botOwner={bot()?.owner}
        botId={bot()?.id ?? null}
        onOpenBotComputerSettings={props.onOpenBotComputerSettings}
        onOpenComputers={props.onOpenComputers}
        homeComputer={homeId()}
        homeComputerView={
          props.group
            ? (props.computers?.find((known) => known.id === homeId()) ?? null)
            : props.computer
        }
        thisComputerOffline={thisComputerOffline()}
        thisComputerId={thisComputerId()}
        botName={bot()?.name ?? props.status.botName()}
        botPicture={bot()?.picture ?? props.bot?.picture}
        files={props.files}
        viewerIsAdmin={props.account.role === "owner" || props.account.role === "admin"}
        billingSupportUrl={props.billingSupportUrl}
        failed={!stopped && props.status.failed()}
        stopped={stopped}
        hasReply={hasReply(run())}
        showBot={!!props.group}
        jobline={jobline}
        voiceJobline={voiceJobline()}
        onOpenSettingsModels={
          props.onOpenModelsSettings
            ? () => props.onOpenModelsSettings?.(bot()?.model ?? "__default__")
            : undefined
        }
        onContinue={
          !props.retiring &&
          !props.group &&
          !unavailable() &&
          props.bot &&
          !props.status.questionWaiting() &&
          (props.modelReadiness === undefined || props.modelReadiness === "ready")
            ? () => props.onSend(t("chat.activity.continuePrompt"), [])
            : !props.retiring &&
                props.group &&
                !props.onOpenThread &&
                canPostGroup(props.group, props.account) &&
                !props.status.questionWaiting() &&
                bot()
              ? () => {
                  const target = bot();
                  if (!target) return;
                  return props.onSend(`@${target.name} ${t("chat.activity.continuePrompt")}`, [], {
                    mentions: [target.id],
                  });
                }
              : undefined
        }
        continueDisabled={props.submitting}
        onOpenRun={
          canReadRun(props.messages, props.account.id, run())
            ? (runId, trigger, focusAction) => props.onOpenRun?.(runId, trigger, focusAction)
            : undefined
        }
        onOpenPlan={jobline && !voiceJobline() ? props.onOpenPlan : undefined}
      />
    );
  }

  // Activity snapshots change on every action. Keep the disclosure and its
  // focus with the Run, not with a snapshot or its position in a Group.
  const CurrentActivity = () => (
    <For each={activities()} keyed={(entry) => entry.run}>
      {(entry) => activityRow(entry)}
    </For>
  );

  // The single Chat's jobline: the one row above the composer that says what
  // the work is and, when the Run can be stopped, offers Stop. A Group keeps
  // its own header Stop and live strip.
  const singleChat = () => !props.group;
  const voiceJobline = () => props.voiceActive === true;
  const waitingOnUser = () =>
    props.status.waitingForAnswer() ||
    props.status.questionWaiting() ||
    props.status.credentialWaiting() ||
    props.status.controlRequest() !== null;
  const waitJobIcon = (): IconName => {
    const status = props.status;
    if (status.waitingReason() === "control_request" || status.waitingReason() === "control") {
      return "monitor";
    }
    if (status.questionWaiting()) return "message";
    if (status.chatApprovalsWaiting().length > 0 || status.approvalWaiting()) return "shield";
    if (status.credentialWaiting()) return "key";
    return "clock";
  };
  const readableRun = (run: string | null | undefined): run is string =>
    typeof run === "string" && run !== "" && canReadRun(props.messages, props.account.id, run);
  const waitJobRun = (): string | null => {
    const status = props.status;
    const candidates: (string | null | undefined)[] = [props.waitingRun];
    const controlRequest = status.controlRequest();
    if (controlRequest) candidates.push(controlRequest.run);
    for (const approval of status.chatApprovalsWaiting()) {
      if ("run" in approval) candidates.push(approval.run);
    }
    for (const question of Object.values(props.questions)) {
      if (
        question.acting === props.account.id &&
        !question.decision &&
        !question.expired &&
        !question.closed
      ) {
        candidates.push(question.run);
      }
    }
    for (const request of props.credentials) {
      if (!request.saved && !request.declined && request.expired !== true) {
        candidates.push(request.run);
      }
    }
    return candidates.find(readableRun) ?? null;
  };
  // Stop belongs to the one real Run the page can stop: its identity comes from
  // the existing canStop/stopTarget, and it never answers an Approval or clears
  // a queued Message. The ordinary running single Chat moves this one control
  // into the composer; every other state keeps it on the jobline.
  const JobStop = () => (
    <Show when={props.canStop && !props.composerStop}>
      <span class="chat__job-pipe" aria-hidden="true" />
      <IconButton
        class="chat__stop chat__job-stop"
        icon="stop"
        size="sm"
        label={
          props.stopping ? t("chat.stopping") : t("chat.stop.aria", { name: props.status.title() })
        }
        title={props.stopping ? t("chat.stopping") : t("chat.stop")}
        loading={props.stopping}
        disabled={props.stopping}
        onClick={() => props.onStop?.()}
      />
    </Show>
  );

  const WaitJobline = () => (
    <div
      class={`chat__jobline chat__jobline--wait${voiceJobline() ? " chat__jobline--voice" : ""}`}
      data-jobline="wait"
      data-voice={voiceJobline() ? "true" : undefined}
    >
      <Show when={waitJobRun()}>
        {(run) => (
          <Button
            variant="ghost"
            class="activity__head chat__job-head"
            onClick={(event) => props.onOpenRun?.(run(), event.currentTarget)}
          >
            <Icon name={waitJobIcon()} size="sm" />
            <span class="activity__title">
              {voiceJobline() ? t("runDetails.viewProcess") : props.status.attention().long}
            </span>
            <Icon name="chevron-right" size="sm" class="activity__chev chat__job-chev" />
          </Button>
        )}
      </Show>
      <Show when={waitJobRun() === null && !voiceJobline()}>
        <div class="activity__head chat__job-head">
          <Icon name={waitJobIcon()} size="sm" />
          <span class="activity__title">{props.status.attention().long}</span>
        </div>
      </Show>
      <JobStop />
    </div>
  );

  const WorkJobline = () => (
    <div
      class={`chat__jobline chat__jobline--work${voiceJobline() ? " chat__jobline--voice" : ""}`}
      data-jobline="work"
      data-voice={voiceJobline() ? "true" : undefined}
    >
      {/* No activity snapshot has arrived yet: the work has no run card to
          open, and the newest request may be a queued successor while Stop
          ends its predecessor, so this row names the work without linking. */}
      <Show when={!voiceJobline()}>
        <div class="activity__head chat__job-head">
          <Spinner size="sm" class="activity__job-spin" />
          <span class="activity__title">{t("chat.working")}</span>
        </div>
      </Show>
      <JobStop />
    </div>
  );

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

  const Stream = () => (
    <div
      class={`chat__stream${props.conversationLoaded ? "" : " chat__stream--loading"}${
        groupStream() ? " chat__stream--group" : ""
      }`}
      ref={(element) => {
        streamEl = element;
        setStreamElement(element);
        props.timeline.setStream(element);
      }}
      onScroll={onStreamScroll}
    >
      <Show when={singleChat() && props.onQuoteSelection}>
        {(take) => (
          <QuoteSelection
            root={() => streamEl}
            conversationId={props.conversationId}
            disabled={props.retiring || props.submitting || props.voiceActive}
            onQuote={take()}
          />
        )}
      </Show>
      <Show when={!props.conversationLoaded}>
        <div class="chat__loading" role="status">
          {t("chat.loading")}
        </div>
      </Show>
      <Show
        when={props.timeline.hasContent()}
        fallback={
          <Show when={!props.hideEmpty} fallback={null}>
            <Show
              when={props.emptyOnboarding ?? null}
              fallback={
                <div
                  class={`chat__empty${props.bot && !props.group && !unavailable() ? " chat__empty--bot" : ""}`}
                >
                  <Show
                    when={props.group}
                    fallback={
                      <Show when={props.bot || unavailable()}>
                        <div class="chat__empty-avatar">
                          <BotAvatar
                            name={props.status.title()}
                            size="lg"
                            picture={props.bot?.picture ?? props.chat?.bot_picture}
                            chatCue={props.emptyAvatarCue ?? null}
                          />
                        </div>
                      </Show>
                    }
                  >
                    {(group) => (
                      <div class="chat__empty-avatar">
                        <MemberPictures
                          group={group()}
                          bots={props.bots ?? []}
                          users={props.users}
                        />
                      </div>
                    )}
                  </Show>
                  {/* A Chat whose Bot left the Space keeps its pictures and the
                    notice under the stream; a "Say hello" prompt would invite a
                    Message the Chat cannot send. */}
                  <Show when={!unavailable()}>
                    <h2>
                      {props.group
                        ? t("group.empty.conversation", { name: props.group.name })
                        : props.conversationLoaded && props.bot
                          ? t("chat.empty.title", { name: props.status.title() })
                          : t("chat.opening")}
                    </h2>
                    <Show when={props.conversationLoaded && props.bot && !props.group}>
                      <p class="chat__empty-greeting">{t("chat.empty.greeting")}</p>
                    </Show>
                    <Show
                      when={
                        props.conversationLoaded &&
                        props.bot &&
                        !props.group &&
                        props.bot.owner !== props.account.id
                      }
                    >
                      <p class="chat__empty-note" data-shared-bot-privacy>
                        <Icon name="lock" size="sm" />
                        <span>
                          {sharedBotOwnerName() !== ""
                            ? t("chat.empty.sharedBy", { owner: sharedBotOwnerName() })
                            : t("chat.empty.sharedPrivate")}
                        </span>
                      </p>
                    </Show>
                    <Show
                      when={
                        props.conversationLoaded &&
                        props.bot &&
                        !props.group &&
                        (props.skippedTemplatePlugins?.length ?? 0) > 0
                      }
                    >
                      <p class="chat__empty-note" data-imported-skipped-plugins>
                        {t("chat.empty.skippedPlugins", {
                          plugins: (props.skippedTemplatePlugins ?? []).join(", "),
                        })}
                      </p>
                    </Show>
                    <Show
                      when={
                        props.conversationLoaded && props.bot && !props.group && props.justConnected
                      }
                    >
                      <p class="chat__empty-ready" role="status">
                        {t("chat.onboarding.ready")}
                      </p>
                    </Show>
                  </Show>
                  <Show
                    when={
                      props.onSuggest &&
                      props.bot &&
                      !props.group &&
                      !unavailable() &&
                      props.conversationLoaded &&
                      props.draft === ""
                    }
                  >
                    <div
                      ref={(element) => {
                        suggestionsBox = element;
                      }}
                      class={`chat__suggestions${suggestionsLive() ? " chat__suggestions--live" : ""}`}
                    >
                      <For each={shownSuggestions()}>
                        {(text, index) => (
                          <button
                            class="chat__suggestion"
                            type="button"
                            onClick={() => props.onSuggest?.(text)}
                          >
                            <Icon
                              name={suggestionIcon(index(), suggestionsLive())}
                              size="lg"
                              class="chat__suggestion-icon"
                            />
                            <span class="chat__suggestion-text">{text}</span>
                            <Icon name="arrow-up-right" size="sm" class="chat__suggestion-arrow" />
                          </button>
                        )}
                      </For>
                    </div>
                  </Show>
                  <Show
                    when={
                      props.conversationLoaded &&
                      props.bot?.primary === true &&
                      props.messages.length === 0 &&
                      !props.group &&
                      channelsEnabled(props.featureFlags ?? {}) &&
                      props.onOpenChannels !== undefined
                    }
                  >
                    <Button
                      variant="link"
                      size="sm"
                      class="chat__channels-link"
                      onClick={() => props.onOpenChannels?.()}
                    >
                      {t("channels.openChat")}
                    </Button>
                  </Show>
                </div>
              }
            >
              {(blocked) => (
                <Loading fallback={null}>
                  <ChatModelOnboarding
                    bot={blocked().bot}
                    readiness={blocked().readiness}
                    account={props.account}
                    privateOwnBot={props.privateOwnBot === true}
                    allowPersonalProviders={props.allowPersonalProviders === true}
                    personalModelDisabled={props.personalModelDisabled === true}
                    hasMessages={false}
                    vendors={props.vendors ?? []}
                    vendorsLoading={props.vendorsLoading}
                    deploymentCredit={props.deploymentCredit ?? null}
                    hasDeploymentModels={props.hasDeploymentModels === true}
                    deploymentModelBlocked={props.deploymentModelBlocked === true}
                    quotaBannerShown={props.quotaBannerShown === true}
                    billingUrl={props.billingUrl ?? null}
                    billingSupportUrl={props.billingSupportUrl ?? null}
                    providerBusy={props.providerBusy === true}
                    providerError={props.error}
                    readFailed={props.readFailed}
                    onRetryWorkspace={props.onRetryWorkspace}
                    onRecheckWorkspace={props.onRecheckWorkspace}
                    onConnectVendor={props.onConnectVendor}
                    onProvider={props.onConnectProvider}
                    onPreviewProvider={props.onPreviewProvider}
                    onTestProvider={props.onTestProvider}
                    onOpenModelsSettings={props.onOpenModelsSettings}
                  />
                </Loading>
              )}
            </Show>
          </Show>
        }
      >
        <Show when={props.hasEarlierMessages && props.onLoadEarlierMessages}>
          <div class="chat__load-earlier">
            <Button
              class="chat__load-earlier-btn"
              disabled={props.loadingEarlierMessages === true}
              ariaBusy={props.loadingEarlierMessages === true}
              onClick={async () => {
                if (!props.onLoadEarlierMessages) return;
                props.timeline.pauseFollowFoot();
                const el = streamEl;
                const beforeHeight = el?.scrollHeight ?? 0;
                const beforeTop = el?.scrollTop ?? 0;
                const loaded = await props.onLoadEarlierMessages();
                if (loaded !== false && el) {
                  queueMicrotask(() => {
                    const delta = el.scrollHeight - beforeHeight;
                    if (delta > 0) el.scrollTop = beforeTop + delta;
                  });
                }
              }}
            >
              {props.loadingEarlierMessages ? t("common.working") : t("chat.loadEarlier")}
            </Button>
          </div>
        </Show>
        <For each={visibleRows()}>
          {(row, index) => {
            const message = row.message;
            const position = () => rowPositions().get(message.id) ?? -1;
            // The row directly above this visible one: a hidden terminal
            // Skill save row is not drawn, so the day/time grouping and
            // author run read the stream as the reader sees it.
            const previous = () => {
              const at = index();
              return at > 0 ? visibleRows()[at - 1]?.message : undefined;
            };
            const newDay = () => {
              const before = previous();
              return !before || startsDay(before, message, locale());
            };
            // A time group opens a span of Messages under one centred time.
            // The day's first Message opens the day and its first group; a
            // lull since the last Message opens another, so a long
            // conversation reads as a few spans, not one endless run.
            const newGroup = () => {
              const before = previous();
              return !before || startsTimeGroup(before, message, locale());
            };
            const isBot = () => message.author.kind === "bot";
            const anchorsHeld = () => heldAnchorId() === message.id;
            const createdBots = () =>
              isBot() && props.onCreatedBot ? message.run_summary?.created_bots : undefined;
            const isRoot = () => !message.thread_id || message.thread_id === message.id;
            // A Question Card carries the Message's own words, so the stream
            // draws the Card as that Message instead of repeating the text in a
            // bubble above it. A record that names no Question still draws its
            // placeholder, so it keeps the text bubble.
            const questionCard = () =>
              message.card?.kind === "question" && Boolean(message.card?.question);
            // A Skill save Card carries the Message's whole content and its
            // record text stays empty; it draws no bubble above the Card.
            const skillSaveCard = () => message.card?.kind === SKILL_SAVE_CARD_KIND;
            const skillSave = () => skillSaveCards().get(message.id);
            const runActivity = createMemo(() =>
              message.run === null ? undefined : activityIndex().get(message.run),
            );
            // When the auto-expanded failed ActivityCard for this 1:1 Run sits
            // directly below a failure-only Bot Message (final row, expanded,
            // no kept prose, files, cards, or created Bots), avoid repeating
            // the exact same failure sentence in a gray bubble directly above
            // it. Group chats keep the bubble because non-acting observers do
            // not see the card's error details and newer messages can interleave.
            const failedActivityCarriesError = createMemo(() => {
              if (props.group || !isBot() || message.run === null) return false;
              if (position() !== props.timeline.rows().length - 1) return false;
              if (!props.status.failed()) return false;
              if (expandedActivityRun() !== message.run) return false;
              const activity = runActivity();
              if (!activity?.failed || activity.error === null) return false;
              if (message.text !== activity.error) return false;
              if (messageFiles(message).length > 0 || message.card || createdBots()?.length) {
                return false;
              }
              return true;
            });
            const hasBubble = () =>
              !!message.text &&
              !questionCard() &&
              !skillSaveCard() &&
              !failedActivityCarriesError();
            // A Bot Message that records a failure keeps its raw text in the
            // record and for copying; the bubble explains it in the reader's
            // language. A truncated reply keeps its generated prose as the
            // Message, which reads as prose and is never replaced.
            // The Run's activity is its own memo: a tool event that changes
            // another Run leaves this one the same value, so `shownText` does
            // not recompute (and neither do its failure checks).
            const shownText = createMemo(() => {
              if (!isBot() || message.run === null) return message.text;
              const activity = runActivity();
              if (activity && !activity.failed) return message.text;
              // A failed Run can keep the prose its Model generated before
              // the failure. Only the failure sentence itself is replaced;
              // kept prose stays the Message it is.
              if (activity?.failed && activity.error !== null && message.text !== activity.error) {
                return message.text;
              }
              const failure =
                activity?.failed && activity.error !== null ? activity.error : message.text;
              // The fixed queue-exhausted sentence has its own reader-facing
              // copy; the record keeps the English sentence for diagnosis.
              if (failureLooksLikeQueueExhausted(failure)) {
                return t("chat.activity.queueExhausted");
              }
              const code =
                activity?.failed && activity.error !== null
                  ? failureCodeOf(activity.errorCode, activity.error)
                  : failureCodeOf(undefined, message.text);
              const quota = quotaFailureOf(
                activity?.failed ? activity.errorCode : undefined,
                activity?.failed ? activity.error : message.text,
              );
              if (quota !== null) {
                return t(
                  quotaFailureKey(
                    quota,
                    props.account.role === "owner" || props.account.role === "admin",
                  ),
                );
              }
              if (code === "budget_exceeded") {
                const copy = budgetFailureCopy(failure, locale());
                return t(copy.key, copy.params);
              }
              return code === null ? message.text : t(failureKey(code));
            });
            // When the latest Bot turn ended from a transient Provider fault
            // (or an output-limit cut), offer one quiet plain-text recovery
            // action right below the bubble: Retry when no tool step ran, or
            // Continue so the Space's interrupted-run handoff carries forward
            // the completed steps.
            const transientRetry = createMemo(() => {
              if (!isBot() || message.run === null) return null;
              if (failedActivityCarriesError()) return null;
              if (position() !== props.timeline.rows().length - 1) return null;
              if (
                unavailable() ||
                props.submitting ||
                props.busy ||
                props.retiring ||
                retryingRun()
              ) {
                return null;
              }
              if (
                props.status.waitingForAnswer() ||
                props.status.questionWaiting() ||
                props.status.approvalWaiting() ||
                props.status.credentialWaiting() ||
                props.status.controlRequest() !== null ||
                props.status.queueLabel() !== null
              ) {
                return null;
              }
              if (activities().some((entry) => !entry.failed)) return null;
              if (props.group) {
                if (props.group.archived === true || !canPostGroup(props.group, props.account)) {
                  return null;
                }
                const botInGroup = props.group.members.some(
                  (entry) => entry.member.kind === "bot" && entry.member.id === message.author.id,
                );
                if (!botInGroup) return null;
              }
              const activity = runActivity();
              if (activity && !activity.failed) return null;
              const code =
                activity?.failed && activity.error !== null
                  ? failureCodeOf(activity.errorCode, activity.error)
                  : failureCodeOf(undefined, message.text);
              if (!isTransientRunFailure(code)) return null;
              const threadTarget = !props.thread
                ? (message.thread_id ?? message.reply_to ?? message.id)
                : undefined;
              const groupRoute = (keepInThread: boolean) =>
                props.group
                  ? {
                      mentions: [message.author.id],
                      ...(keepInThread && threadTarget !== undefined
                        ? { replyTo: threadTarget, thread: threadTarget }
                        : {}),
                    }
                  : undefined;
              const hasPriorWork =
                (activity?.actions.length ?? 0) > 0 || (message.run_summary?.action_count ?? 0) > 0;
              if (code === "truncated" || hasPriorWork) {
                const prompt = t("chat.failure.continuePrompt");
                const botName = props.identity.authorName(message);
                return {
                  mode: "continue" as const,
                  label: t("chat.failure.continue"),
                  text: props.group ? `@${botName} ${prompt}` : prompt,
                  route: groupRoute(true),
                };
              }
              const prev = previous();
              const canRetryPrev =
                message.automation == null &&
                !(props.group && !props.thread) &&
                prev !== undefined &&
                (message.reply_to == null || message.reply_to === prev.id) &&
                ((prev.runs?.length ?? 0) === 0 || (prev.runs ?? []).includes(message.run)) &&
                prev.author.kind === "user" &&
                prev.author.id === props.account.id &&
                prev.text.trim().length > 0 &&
                messageFiles(prev).length === 0;
              if (canRetryPrev) {
                return {
                  mode: "retry" as const,
                  label: t("chat.failure.retry"),
                  text: prev.text,
                  route: groupRoute(message.thread_id != null),
                };
              }
              const prompt = t("chat.failure.continuePrompt");
              const botName = props.identity.authorName(message);
              return {
                mode: "continue" as const,
                label: t("chat.failure.continue"),
                text: props.group ? `@${botName} ${prompt}` : prompt,
                route: groupRoute(true),
              };
            });
            const summary = () => {
              const entry = message.run_summary;
              if (!isBot() || !entry?.has_details || !props.onOpenRun) return null;
              return canReadRun(props.messages, props.account.id, entry.run) ? entry : null;
            };
            const rootTask = createMemo(() =>
              props.group && isRoot()
                ? props.tasks?.find((task) => task.root_message === message.id)
                : undefined,
            );
            const isOwnUser = () =>
              message.author.kind === "user" && message.author.id === props.account.id;
            // Only the User's own User Message from an external chat channel is
            // marked: a Bot reply and a native client Message carry no origin.
            const sourceChannel = () =>
              isOwnUser() && !isBot() ? message.source_channel : undefined;
            const sourceChannelLabel = () => {
              const channel = sourceChannel();
              if (!channel) return undefined;
              return channel === "weixin"
                ? t("chat.message.source.weixin")
                : t("chat.message.source.telegram");
            };
            const sourceChannelIcon = () =>
              sourceChannel() === "weixin" ? "channel-weixin" : "channel-telegram";
            const source = createMemo(
              () =>
                singleChat() &&
                message.chat === props.conversationId &&
                message.author.kind === "bot" &&
                message.author.id === props.chat?.bot &&
                !message.card &&
                hasBubble() &&
                shownText() === message.text,
            );
            const quoted = createMemo(() =>
              singleChat() && isOwnUser() ? readChatQuote(message.text, message.reply_to) : null,
            );
            const screenContext = createMemo(() =>
              !isBot() && !quoted() ? parseScreenContextMessage(message.text) : null,
            );
            const [screenContextOpen, setScreenContextOpen] = createSignal(false);
            const author = () => props.identity.authorName(message);
            // One controller per Message owns its copy, read-aloud, Run, and
            // quote state; the hover controls and the bubble context menu both
            // read it, so a copy or a reading is never registered twice.
            let bubbleEl: HTMLDivElement | undefined;
            const actions = createMessageActionsController({
              get text() {
                if (isBot()) return hasBubble() ? message.text : cardPlainText(message.card);
                if (!hasBubble()) return undefined;
                const parsed = screenContext();
                return parsed && parsed.body !== "" ? parsed.body : message.text;
              },
              get onQuote() {
                return source() &&
                  props.onQuoteSelection &&
                  !props.submitting &&
                  !props.retiring &&
                  !props.voiceActive
                  ? () =>
                      props.onQuoteSelection?.({
                        messageId: message.id,
                        text: markdownToClipboard(message.text).plain.trim(),
                      })
                  : undefined;
              },
              get summary() {
                return summary();
              },
              get onOpenRun() {
                return props.onOpenRun;
              },
              get commands() {
                return props.commands;
              },
              get onOpenModelsSettings() {
                return props.onOpenModelsSettings;
              },
              get playback() {
                return props.playback;
              },
              get botId() {
                return isBot() ? message.author.id : undefined;
              },
              get botName() {
                return author();
              },
              get messageId() {
                return message.id;
              },
              get conversationId() {
                return props.conversationId;
              },
              get plainCopy() {
                return !isBot();
              },
            });
            const bubbleMenuItems = () =>
              messageBubbleMenuItems(
                {
                  grouped: props.group != null,
                  bot: isBot(),
                  root: isRoot(),
                  hasTask: rootTask() !== undefined,
                  canPost: props.group ? canPostGroup(props.group, props.account) : false,
                  canTrackFromChat: props.canTrackFromChat === true && !props.group,
                  hideReply: props.hideReply === true,
                  author: author(),
                  reply: () => props.onReply(message),
                  promote: () => props.onPromoteTask?.(message),
                  runTrigger: () => (bubbleEl ? messageMenuAnchor(bubbleEl) : undefined),
                },
                actions,
              );
            const openBubbleMenu = (
              bubble: HTMLElement,
              point: { x: number; y: number } | null,
              sheet = false,
            ): boolean => {
              if (!bubbleMenuable()) return false;
              const minItems = sheet ? 1 : 2;
              if (bubbleMenuItems().length < minItems) return false;
              setBubbleMenu({
                messageId: message.id,
                anchor: messageMenuAnchor(bubble),
                point,
                sheet,
              });
              return true;
            };
            // A one-to-one User Message keeps its native menu unless tracking
            // into a Group is available alongside Copy. Every other bubble is
            // a right-click target and a keyboard menu target when focused.
            const bubbleMenuable = () =>
              isBot() || Boolean(props.group) || props.canTrackFromChat === true;
            const onBubbleContextMenu = (event: MouseEvent & { currentTarget: HTMLDivElement }) => {
              if (!bubbleMenuable()) return;
              if (phoneBubbleSheet()) return;
              if (shouldYieldToNativeContextMenu(event)) return;
              // Files and quoted cards embedded in a bubble keep their own
              // pointer behavior; a right-click on them is not a bubble menu.
              if (
                (event.target as Element | null)?.closest(
                  ".message-files, .chat__sent-quote, .chat__screen-context",
                )
              ) {
                return;
              }
              if (
                !openBubbleMenu(event.currentTarget, {
                  x: event.clientX,
                  y: event.clientY,
                })
              ) {
                return;
              }
              event.preventDefault();
            };
            const onBubbleKeyDown = (event: KeyboardEvent & { currentTarget: HTMLDivElement }) => {
              if (!bubbleMenuable()) return;
              if (event.target !== event.currentTarget) return;
              if (!isContextMenuKey(event)) return;
              if (!openBubbleMenu(event.currentTarget, null, phoneBubbleSheet())) return;
              event.preventDefault();
            };
            const onBubbleClick = (event: MouseEvent & { currentTarget: HTMLDivElement }) => {
              if (!phoneBubbleSheet()) return;
              if (!bubbleMenuable()) return;
              const target = event.target instanceof Element ? event.target : null;
              if (
                target?.closest(
                  "a[href], button, .message-files, .chat__sent-quote, .chat__screen-context, pre, code",
                )
              ) {
                return;
              }
              const selection = window.getSelection?.();
              if (selection && selection.toString().trim() !== "") return;
              if (!openBubbleMenu(event.currentTarget, null, true)) return;
            };
            const handoffSource = () =>
              message.handoff
                ? props.identity.botNameOf(
                    message.handoff.path[message.handoff.path.length - 2] ?? message.author.id,
                  )
                : "";
            const handoffTarget = () =>
              message.handoff
                ? props.identity.botNameOf(
                    message.handoff.path[message.handoff.path.length - 1] ?? "",
                  )
                : "";
            const handoffPath = () =>
              message.handoff?.path.map(props.identity.botNameOf).join(" / ") ?? "";
            // A run of turns by one author keeps one acting mark on the turn
            // that starts it; the day's first turn starts a run too.
            const startsRun = () => {
              const before = previous();
              return !before || startsAuthorRun(before, message, locale());
            };
            // The row is kept attached, in its place, while its app answers
            // the teardown request; it is only hidden, never moved, because a
            // moved iframe resets the document the app is running in. A view
            // the page is retiring hides and closes every app row the same
            // way: the page keeps the frame alive until the app answers.
            const hidden = () => props.retiring === true || props.timeline.retiringRow(row);
            const codingEntry = () => props.codingAction?.(message) ?? null;
            // Card rows need more space than consecutive text bubbles.
            const rowClass = () => {
              const parts = [
                "chat-row",
                isBot() || !isOwnUser() ? "chat-row--bot" : "chat-row--user",
              ];
              if (
                message.card ||
                messageFiles(message).length > 0 ||
                rootTask() ||
                createdBots()?.length
              )
                parts.push("chat-row--card");
              if (props.group && startsRun()) parts.push("chat-row--author-change");
              if (props.group && summaries().has(message.id)) parts.push("chat-row--root");
              if (props.group && props.activeThread === message.id)
                parts.push("chat-row--thread-active");
              if (docContinuation(message.id)) parts.push("chat-row--doc-continuation");
              if (hidden()) parts.push("chat-row--closing");
              return parts.join(" ");
            };
            return (
              <>
                <For each={cardsBefore(position())}>{renderTimelineCard}</For>
                <Show when={firstUnreadMessageId() === message.id}>
                  <div class="chat__unread-divider" role="note" data-unread-divider="true">
                    <span>{t("chat.unread.divider")}</span>
                  </div>
                </Show>
                <Show when={anchorsHeld() ? anchoredHeld() : null}>
                  {(held) => activityRow(held)}
                </Show>
                <div class={rowClass()} aria-hidden={hidden() ? "true" : undefined}>
                  <Show when={newDay()}>
                    <div class="chat__day">
                      {groupStream() ? (
                        <span class="chat__day-label">
                          <Icon name="calendar" size="sm" class="chat__day-calendar" />
                          <time datetime={message.at}>{dayLabel(message.at, locale())}</time>
                        </span>
                      ) : (
                        <time datetime={message.at}>
                          <Show when={previous() || !isToday(new Date(message.at))}>
                            {dayLabel(message.at, locale())}
                            {" · "}
                          </Show>
                          {timeOfDay(message.at)}
                        </time>
                      )}
                    </div>
                  </Show>
                  <Show when={!groupStream() && !newDay() && newGroup()}>
                    <div class="chat__time">
                      <time datetime={message.at}>{timeOfDay(message.at)}</time>
                    </div>
                  </Show>
                  <article
                    class={`chat__turn ${isBot() || !isOwnUser() ? "chat__turn--bot" : "chat__turn--user"}`}
                    data-message={message.id}
                    tabindex={-1}
                  >
                    <span class="sr-only">{author()}</span>
                    <Show when={props.group}>
                      <div
                        class={`chat__author-line${groupStream() && isOwnUser() ? " chat__author-line--own" : ""}`}
                      >
                        <Show
                          when={
                            isBot() &&
                            !groupStream() &&
                            !(props.thread !== undefined && props.mobile === true)
                          }
                        >
                          <BotAvatar
                            name={author()}
                            picture={props.identity.botOf(message.author.id)?.picture}
                            size="sm"
                          />
                        </Show>
                        <Show
                          when={
                            (groupStream() && groupPhone() && !isOwnUser()) ||
                            (props.thread !== undefined && props.mobile === true && !isOwnUser())
                              ? groupAvatar(message.author)
                              : null
                          }
                        >
                          {(avatar) => (
                            <span class="chat__author-line-avatar" aria-hidden="true">
                              <GroupAvatarFace avatar={avatar()} />
                            </span>
                          )}
                        </Show>
                        <span class="chat__author" aria-hidden="true">
                          {author()}
                        </span>
                        <Show
                          when={
                            (groupStream() && !groupPhone()) ||
                            (props.thread !== undefined && props.mobile === true)
                          }
                        >
                          <time class="chat__author-time" datetime={message.at}>
                            {timeOfDay(message.at)}
                          </time>
                        </Show>

                        {/* Keep the actions on the inner side of the author, so
                          revealing them never shifts the author or time. */}
                        <div class="chat__turn-actions">
                          <Show when={!props.hideReply}>
                            <IconButton
                              class="chat__reply"
                              icon="message"
                              size="xs"
                              label={t("group.reply.to", { name: author() })}
                              onClick={() => props.onReply(message)}
                            />
                          </Show>
                          <Show
                            when={
                              isRoot() &&
                              rootTask() === undefined &&
                              canPostGroup(props.group!, props.account)
                            }
                          >
                            <IconButton
                              icon="kanban"
                              size="xs"
                              label={t("task.promote")}
                              onClick={() => props.onPromoteTask?.(message)}
                            />
                          </Show>
                          {/* A Group message's menu accelerates the visible
                              actions; a User bubble adds its own copy control
                              beside reply and promote so no action is
                              right-click only. */}
                          <Show when={!isBot() && hasBubble()}>
                            <IconButton
                              class="chat__turn-copy"
                              icon={actions.copyIcon()}
                              size="xs"
                              label={actions.copyLabel()}
                              data-state={actions.copyState()}
                              onClick={actions.copy}
                            />
                          </Show>
                        </div>
                        <Show when={!isBot() && hasBubble()}>
                          <span class="sr-only" role="status" aria-live="polite">
                            {actions.copyFeedback()?.label ?? ""}
                          </span>
                        </Show>
                      </div>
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
                      <Show when={isBot() ? message.automation : null}>
                        {(automation) => (
                          <p class="chat__automation" role="note">
                            <Icon name="repeat" size="sm" />
                            <span>{t("chat.automation", { name: automation().name })}</span>
                          </p>
                        )}
                      </Show>
                      <Show
                        when={groupStream() && !groupPhone() ? groupAvatar(message.author) : null}
                      >
                        {(avatar) => (
                          <span class="chat__author-avatar" aria-hidden="true">
                            <GroupAvatarFace avatar={avatar()} />
                          </span>
                        )}
                      </Show>
                      <Show
                        when={
                          !failedActivityCarriesError() &&
                          (hasBubble() ||
                            summary() ||
                            (isBot() && Boolean(cardPlainText(message.card))))
                        }
                      >
                        <div
                          class={`chat__bubble-row${hasBubble() ? "" : " chat__bubble-row--card-only"}`}
                        >
                          <Show when={!props.group && !isBot() && hasBubble()}>
                            <div class="chat__user-actions" data-state={actions.copyState()}>
                              <TimelineTooltipButton
                                class="chat__copy"
                                label={actions.copyLabel()}
                                onClick={actions.copy}
                              >
                                <Icon name={actions.copyIcon()} size="sm" />
                              </TimelineTooltipButton>
                              <span class="sr-only" role="status" aria-live="polite">
                                {actions.copyFeedback()?.label ?? ""}
                              </span>
                            </div>
                          </Show>
                          <Show when={hasBubble() && sourceChannel()}>
                            <Tooltip
                              content={sourceChannelLabel() ?? ""}
                              describe={false}
                              class="chat__source-channel-anchor"
                            >
                              <span
                                class="chat__source-channel"
                                role="img"
                                aria-label={sourceChannelLabel()}
                              >
                                <Icon name={sourceChannelIcon()} size="sm" />
                              </span>
                            </Tooltip>
                          </Show>
                          <Show when={hasBubble()}>
                            {/* biome-ignore lint/a11y/noStaticElementInteractions: the bubble is the right-click target; every action also has a visible button inside the same Message, and the keyboard shortcut only fires when the bubble itself holds focus. */}
                            <div
                              ref={(element) => {
                                bubbleEl = element;
                              }}
                              class={`chat__bubble ${isBot() || !isOwnUser() ? "chat__bubble--bot" : "chat__bubble--user"}`}
                              data-quote-source={source() ? message.id : undefined}
                              tabindex={bubbleMenuable() ? -1 : undefined}
                              onContextMenu={onBubbleContextMenu}
                              onKeyDown={onBubbleKeyDown}
                              onClick={onBubbleClick}
                            >
                              <Show when={quoted()}>
                                {(entry) => (
                                  <button
                                    type="button"
                                    class="chat__sent-quote"
                                    data-quote-sent
                                    aria-label={t("chat.quote.open", { text: entry().quote.text })}
                                    onPointerDown={(event) => {
                                      if (event.button === 0) event.preventDefault();
                                    }}
                                    onClick={() => void props.timeline.locateQuote(entry().quote)}
                                  >
                                    <Icon name="quote" size="sm" />
                                    <span>{entry().quote.text}</span>
                                  </button>
                                )}
                              </Show>
                              <Show when={screenContext()}>
                                {(parsed) => {
                                  const summaryLabel = () =>
                                    parsed().contexts.length > 1
                                      ? t("chat.screenContext.count", {
                                          count: parsed().contexts.length,
                                        })
                                      : escapeControls(parsed().contexts[0]?.header ?? "");
                                  return (
                                    <div class="chat__screen-context">
                                      <button
                                        type="button"
                                        class="chat__screen-context-toggle"
                                        aria-expanded={screenContextOpen() ? "true" : "false"}
                                        onClick={() => setScreenContextOpen((open) => !open)}
                                      >
                                        <Icon name="pointer" size="sm" />
                                        <span>{summaryLabel()}</span>
                                        <Icon
                                          name={
                                            screenContextOpen() ? "chevron-down" : "chevron-right"
                                          }
                                          size="sm"
                                        />
                                      </button>
                                      <Show when={screenContextOpen()}>
                                        <div class="chat__screen-context-list">
                                          <For each={parsed().contexts}>
                                            {(ctx) => (
                                              <div class="chat__screen-context-item">
                                                <span class="chat__screen-context-header">
                                                  {escapeControls(ctx.header)}
                                                </span>
                                                <Show when={ctx.url}>
                                                  {(url) => (
                                                    <span class="chat__screen-context-url">
                                                      {escapeControls(url())}
                                                    </span>
                                                  )}
                                                </Show>
                                                <Show when={ctx.textPreview}>
                                                  {(preview) => (
                                                    <p class="chat__screen-context-text">
                                                      {escapeControls(preview())}
                                                    </p>
                                                  )}
                                                </Show>
                                              </div>
                                            )}
                                          </For>
                                        </div>
                                      </Show>
                                    </div>
                                  );
                                }}
                              </Show>
                              <Show
                                when={isBot()}
                                fallback={
                                  <Show when={screenContext()?.body !== ""}>
                                    <p class="chat__text">
                                      <Show
                                        when={groupStream()}
                                        fallback={
                                          screenContext()?.body ?? quoted()?.body ?? message.text
                                        }
                                      >
                                        <GroupMentionText
                                          text={screenContext()?.body ?? message.text}
                                          bots={groupMentionBots(message)}
                                          allBots={message.all_bots === true}
                                        />
                                      </Show>
                                    </p>
                                  </Show>
                                }
                              >
                                <Markdown text={shownText()} />
                              </Show>
                              {/* A Message sent with text and Files is one
                                  bubble: the Files follow the prose inside it
                                  instead of reading as a second bubble. */}
                              <Show when={messageFiles(message).length > 0}>
                                <MessageFiles
                                  ids={messageFiles(message)}
                                  files={props.files}
                                  enhanced={!props.group}
                                  messageId={message.id}
                                  chatId={props.conversationId}
                                  fold={foldController()}
                                  documentGroups={documentGroups().byMessage.get(message.id)}
                                  playback={props.playback}
                                />
                              </Show>
                            </div>
                          </Show>
                          <Show when={isBot()}>
                            <MessageActions controller={actions} compact={compactActions()} />
                          </Show>
                        </div>
                      </Show>
                      <Show when={transientRetry()}>
                        {(action) => (
                          <div class="chat__retry-row">
                            <Button
                              variant="quiet"
                              size="sm"
                              class="chat__retry-action"
                              disabled={props.submitting || retryingRun()}
                              onClick={() => {
                                if (retryingRun()) return;
                                setRetryingRun(true);
                                const nextAction = action();
                                void Promise.resolve(
                                  props.onSend(nextAction.text, [], nextAction.route),
                                )
                                  .then((outcome) => {
                                    if (
                                      outcome === "sent" &&
                                      props.group &&
                                      !props.thread &&
                                      nextAction.route?.thread
                                    ) {
                                      props.onOpenThread?.(nextAction.route.thread, false);
                                    }
                                  })
                                  .finally(() => setRetryingRun(false));
                              }}
                            >
                              {action().label}
                            </Button>
                          </div>
                        )}
                      </Show>
                      <For each={createdBots()}>
                        {(result) => (
                          <Show when={props.identity.botOf(result.bot)}>
                            {(bot) => (
                              <CreatedBotCard
                                bot={bot()}
                                instructionsFailed={
                                  result.instructions_failed && !bot().instructions
                                }
                                onOpen={(destination) => props.onCreatedBot?.(bot(), destination)}
                              />
                            )}
                          </Show>
                        )}
                      </For>
                      <Show when={!hasBubble() && messageFiles(message).length > 0}>
                        <Show
                          when={sourceChannel()}
                          fallback={
                            <MessageFiles
                              ids={messageFiles(message)}
                              files={props.files}
                              enhanced={!props.group}
                              messageId={message.id}
                              chatId={props.conversationId}
                              fold={foldController()}
                              documentGroups={documentGroups().byMessage.get(message.id)}
                              playback={props.playback}
                            />
                          }
                        >
                          <div class="chat__files-row">
                            <Tooltip
                              content={sourceChannelLabel() ?? ""}
                              describe={false}
                              class="chat__source-channel-anchor"
                            >
                              <span
                                class="chat__source-channel"
                                role="img"
                                aria-label={sourceChannelLabel()}
                              >
                                <Icon name={sourceChannelIcon()} size="sm" />
                              </span>
                            </Tooltip>
                            <MessageFiles
                              ids={messageFiles(message)}
                              files={props.files}
                              enhanced={!props.group}
                              messageId={message.id}
                              chatId={props.conversationId}
                              fold={foldController()}
                              documentGroups={documentGroups().byMessage.get(message.id)}
                              playback={props.playback}
                            />
                          </div>
                        </Show>
                      </Show>
                      {/* A Message shows its Card beside its text; neither is
                        nested in the other. A Question Card is the exception:
                        it renders the Message's own words, so no bubble
                        repeats them. */}
                      <Show when={message.card}>
                        {(card) => (
                          <Switch fallback={<CardPlaceholder kind={card().kind} />}>
                            <Match when={card().kind === "app"}>
                              <AppCard
                                card={card()}
                                file={cardFile(props.files, card().file)}
                                message={message.id}
                                conversation={
                                  props.group && props.onOpenThread
                                    ? appContextKey(props.group.id, message.thread_id ?? message.id)
                                    : props.conversationId
                                }
                                commands={props.commands}
                                onSend={(text) =>
                                  props.onSend(
                                    text,
                                    [],
                                    props.group && props.onOpenThread
                                      ? {
                                          replyTo: message.id,
                                          thread: message.thread_id ?? message.id,
                                        }
                                      : undefined,
                                  )
                                }
                                onOpenPlugins={props.onOpenPlugins}
                                closing={hidden()}
                                onClosed={() => props.timeline.removeRow(row)}
                              />
                            </Match>
                            <Match when={card().kind === "page"}>
                              <PageCard
                                card={card()}
                                commands={props.commands}
                                pageEvents={props.pageEvents}
                                onOpen={props.onOpenPage}
                              />
                            </Match>
                            <Match when={card().kind === INVITATION_CARD_KIND}>
                              <InvitationCard
                                card={card()}
                                peopleEvents={props.peopleEvents ?? 0}
                              />
                            </Match>
                            <Match when={card().kind === ACTION_CARD_KIND}>
                              <ActionBarCard
                                card={card()}
                                onOpen={(target) => props.onOpenAction?.(target) ?? null}
                              />
                            </Match>
                            <Match when={card().kind === BOT_TEMPLATE_CARD_KIND}>
                              <BotTemplateCard
                                card={card()}
                                status={templateCardState(message, card()).status}
                                action={templateCardState(message, card()).action}
                                templateLink={templateLinkStateFor(message).link}
                                onViewDetails={(reference) =>
                                  props.onOpenTemplateCard?.(
                                    reference,
                                    message.author.kind === "bot"
                                      ? message.author.id
                                      : (props.bot?.id ?? ""),
                                    templateCardState(message, card()).status,
                                  )
                                }
                              />
                            </Match>
                            <Match when={card().kind === SKILL_SAVE_CARD_KIND}>
                              <SkillSaveCard
                                card={card()}
                                view={skillSave()}
                                commands={props.commands}
                                onRefreshConversation={props.onRefreshConversation}
                              />
                            </Match>
                            <Match when={card().kind === TASK_CARD_KIND}>
                              <TaskRefCard
                                card={card()}
                                liveState={(ref) =>
                                  props.liveTaskOf?.(ref.task)?.state ??
                                  props.tasks?.find((known) => known.task === ref.task)?.state ??
                                  null
                                }
                                liveTitle={(ref) =>
                                  props.liveTaskOf?.(ref.task)?.title ??
                                  props.tasks?.find((known) => known.task === ref.task)?.title ??
                                  null
                                }
                                groupName={(groupId) =>
                                  props.groups?.find((known) => known.id === groupId)?.name ??
                                  props.boards?.find((known) => known.board === groupId)?.name ??
                                  null
                                }
                                onOpen={props.onOpenTaskRef}
                              />
                            </Match>
                            <Match when={card().kind === VIEW_CARD_KIND}>
                              <ViewCard
                                card={card()}
                                files={props.files}
                                onPrompt={
                                  (props.onPrompt ?? props.onSuggest) &&
                                  !unavailable() &&
                                  (props.group
                                    ? canPostGroup(props.group, props.account) &&
                                      !props.activeThread
                                    : Boolean(props.bot) &&
                                      (props.modelsLoaded ?? true) &&
                                      (props.modelReadiness === undefined ||
                                        props.modelReadiness === "ready" ||
                                        (props.modelReadiness === "model_unavailable" &&
                                          props.canSwitchModel === true)))
                                    ? (props.onPrompt ?? props.onSuggest)
                                    : undefined
                                }
                              />
                            </Match>
                            <Match when={card().kind === WIDGET_CARD_KIND}>
                              <InlineWidgetCard
                                card={card()}
                                messageId={message.id}
                                canPromote={
                                  !unavailable() &&
                                  (props.group
                                    ? canPostGroup(props.group, props.account)
                                    : Boolean(props.bot))
                                }
                                onOpenPage={props.onOpenPage}
                                onSend={
                                  !unavailable() &&
                                  (props.group
                                    ? canPostGroup(props.group, props.account)
                                    : Boolean(props.bot) &&
                                      (props.modelsLoaded ?? true) &&
                                      (props.modelReadiness === undefined ||
                                        props.modelReadiness === "ready" ||
                                        (props.modelReadiness === "model_unavailable" &&
                                          props.canSwitchModel === true)))
                                    ? (text) =>
                                        props.onSend(
                                          text,
                                          [],
                                          props.group && props.onOpenThread
                                            ? {
                                                replyTo: message.id,
                                                thread: message.thread_id ?? message.id,
                                              }
                                            : undefined,
                                        )
                                    : undefined
                                }
                                onPrompt={
                                  (props.onPrompt ?? props.onSuggest) &&
                                  !unavailable() &&
                                  (props.group
                                    ? canPostGroup(props.group, props.account) &&
                                      !props.activeThread
                                    : Boolean(props.bot) &&
                                      (props.modelsLoaded ?? true) &&
                                      (props.modelReadiness === undefined ||
                                        props.modelReadiness === "ready" ||
                                        (props.modelReadiness === "model_unavailable" &&
                                          props.canSwitchModel === true)))
                                    ? (props.onPrompt ?? props.onSuggest)
                                    : undefined
                                }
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
                                    viewer={props.account.id}
                                    // A one-to-one Chat decides a plain choice
                                    // from the row the reader presses. A Group
                                    // stream keeps Send: its answer speaks for
                                    // the reader to everyone in the Group.
                                    direct={!props.group}
                                    canAnswer={
                                      props.group
                                        ? canPostGroup(props.group, props.account) &&
                                          (props.answerableQuestions === undefined ||
                                            props.answerableQuestions[question().question] !==
                                              undefined)
                                        : question().acting === props.account.id
                                    }
                                    actingName={props.identity.userNameOf(question().acting)}
                                    pending={props.decidingQuestion === question().question}
                                    closed={question().closed === true}
                                    readOnly={unavailable()}
                                    onDecide={props.onDecideQuestion}
                                  />
                                );
                              }}
                            </Match>
                          </Switch>
                        )}
                      </Show>
                    </div>
                    <Show
                      when={
                        props.group &&
                        props.thread !== undefined &&
                        props.mobile === true &&
                        isOwnUser() &&
                        hasBubble()
                      }
                    >
                      <time class="thread-self-time" datetime={message.at}>
                        {timeOfDay(message.at)}
                      </time>
                    </Show>
                    <Show
                      when={(!props.group || props.thread !== undefined) && codingEntry() !== null}
                    >
                      <Show
                        when={props.thread !== undefined && props.mobile === true}
                        fallback={
                          <div class="msg-links msg-links--message">
                            <Show when={codingEntry()}>
                              {(action) => (
                                <button
                                  class="coding-entry coding-entry--message"
                                  type="button"
                                  aria-label={action().ariaLabel}
                                  onClick={() => action().onSelect()}
                                >
                                  <Icon name="coding" size="sm" />
                                  <span>{t("chat.coding.entry")}</span>
                                  <Icon name="chevron-right" size="sm" />
                                </button>
                              )}
                            </Show>
                          </div>
                        }
                      >
                        <Show when={codingEntry()}>
                          {(action) => (
                            <button
                              class={`coding-trace${action().status === "running" ? " coding-trace--running" : " coding-trace--ended"}`}
                              data-coding-state={action().status ?? "ended"}
                              type="button"
                              aria-label={action().ariaLabel}
                              onClick={() => action().onSelect()}
                            >
                              <Show when={action().status === "running"}>
                                <span class="thread-pulse" aria-hidden="true" />
                              </Show>
                              <Icon name="coding" size="sm" />
                              <span class="coding-trace__title">
                                {action().title ?? t("chat.coding.entry")}
                              </span>
                              <span class="coding-trace__meta">
                                {[action().toolLabel, action().duration]
                                  .filter((part) => part)
                                  .join(" · ")}
                                <Icon name="chevron-right" size="sm" />
                              </span>
                            </button>
                          )}
                        </Show>
                      </Show>
                    </Show>
                    <Show when={props.thread === undefined && rootTask()}>
                      {(task) => (
                        <TaskCard
                          task={task()}
                          group={props.group!}
                          account={props.account}
                          users={props.users ?? []}
                          bots={props.bots ?? []}
                          tasks={props.tasks ?? []}
                          titles={props.titles}
                          commands={props.commands}
                          onEdit={(changed, options) => props.onEditTask?.(changed, options)}
                          onChanged={() => props.onTaskChanged?.()}
                          onOpen={
                            props.onOpenThread
                              ? (opened) => props.onOpenThread?.(opened.thread)
                              : undefined
                          }
                        />
                      )}
                    </Show>
                    <Show when={props.group && props.thread === undefined}>
                      {(() => {
                        const summary = () => summaries().get(message.id);
                        const unread = () => props.unreadThreads?.[message.id];
                        const waitingThread = () =>
                          props.waitingThreadIds?.has(message.id) === true ||
                          summary()?.status === "waiting";
                        const coding = () => codingEntry();
                        const draft = () => (props.threadDrafts?.[message.id] ?? "").trim() !== "";
                        const replyCount = () => summary()?.thread.reply_count ?? 0;
                        // A settled topic draws its row once it has replies, a
                        // draft, or unread replies. A running or waiting topic
                        // draws one while live even if the summary has not landed yet.
                        const showReplies = () =>
                          summary() !== undefined &&
                          (replyCount() > 0 || draft() || unread() !== undefined);
                        const waiting = () => waitingByThread().get(message.id);
                        const liveCoding = () => props.codingThread?.(message.id) ?? null;
                        const runningCoding = () => liveCoding()?.running ?? 0;
                        const isWaiting = () =>
                          waiting() !== undefined || summary()?.status === "waiting";
                        const isRunning = () =>
                          !isWaiting() && (summary()?.status === "working" || runningCoding() > 0);
                        const state = (): "settled" | "running" | "waiting" =>
                          isWaiting() ? "waiting" : isRunning() ? "running" : "settled";
                        const showRow = () => showReplies() || isWaiting() || isRunning();
                        const waitingPrompt = () => {
                          if (!isWaiting()) return null;
                          return (
                            (
                              waiting()?.prompt ||
                              plainPreview(summary()?.thread.latest?.preview ?? "")
                            ).trim() || t("chat.waiting.short")
                          );
                        };
                        const rowCountLabel = () =>
                          replyCount() === 0 && !draft() && state() === "running"
                            ? t("chat.working")
                            : replyLabel(replyCount());
                        const rowAvatar = (): GroupAvatar | null => {
                          if (state() === "waiting") {
                            const bot = waiting()?.bot;
                            if (bot) {
                              const avatar = groupAvatar({ kind: "bot", id: bot });
                              if (avatar) return avatar;
                            }
                          }
                          if (state() === "running") {
                            const bot = liveCoding()?.bot;
                            if (bot) {
                              const avatar = groupAvatar({ kind: "bot", id: bot });
                              if (avatar) return avatar;
                            }
                          }
                          return groupAvatar(summary()?.thread.latest?.author ?? message.author);
                        };
                        const rowTime = () => {
                          const current = summary();
                          if (!current) return "";
                          return timeOfDay(
                            current.thread.latest?.at ?? current.thread.last_activity,
                          );
                        };
                        const preview = () =>
                          plainPreview(summary()?.thread.preview ?? message.text);
                        const rowLabel = () => {
                          const prompt = waitingPrompt();
                          if (prompt !== null) {
                            return `${prompt} · ${t("group.threads.openRow", { preview: preview() })}`;
                          }
                          const unreadLabel = unread() ? `${t("group.threads.newReplies")} · ` : "";
                          return `${unreadLabel}${rowCountLabel()} · ${t("group.threads.openRow", {
                            preview: preview(),
                          })}`;
                        };
                        return (
                          <>
                            <Show when={groupPhone()}>
                              <Show when={showRow()}>
                                <div class="msg-links msg-links--root">
                                  <button
                                    class={`group-thread-root${unread() ? " is-unread" : ""}`}
                                    data-thread-state={state()}
                                    data-thread-unread={unread() ? "true" : undefined}
                                    type="button"
                                    aria-label={rowLabel()}
                                    onClick={() => props.onOpenThread?.(message.id)}
                                  >
                                    <Show
                                      when={state() === "waiting"}
                                      fallback={
                                        <>
                                          <span class="group-thread-root__reply">
                                            <Show when={rowAvatar()}>
                                              {(avatar) => (
                                                <span
                                                  class="group-thread-root__avatar"
                                                  aria-hidden="true"
                                                >
                                                  <GroupAvatarFace avatar={avatar()} />
                                                </span>
                                              )}
                                            </Show>
                                            <Show when={unread()}>
                                              <span
                                                class="group-thread-root__dot"
                                                aria-hidden="true"
                                              />
                                            </Show>
                                            <span class="group-thread-root__count">
                                              {rowCountLabel()}
                                            </span>
                                            <Show when={summary()}>
                                              <span class="group-thread-root__time">
                                                · {rowTime()}
                                              </span>
                                            </Show>
                                          </span>
                                          <Show when={state() === "running"}>
                                            <span class="group-thread-root__live">
                                              <span class="thread-pulse" aria-hidden="true" />
                                              <Show when={runningCoding() > 0}>
                                                <Icon name="coding" size="sm" />
                                                <span>×{runningCoding()}</span>
                                              </Show>
                                            </span>
                                          </Show>
                                          <Icon
                                            name="chevron-right"
                                            size="sm"
                                            class="group-thread-root__chev"
                                          />
                                        </>
                                      }
                                    >
                                      <span class="group-thread-root__reply">
                                        <Show when={rowAvatar()}>
                                          {(avatar) => (
                                            <span
                                              class="group-thread-root__avatar"
                                              aria-hidden="true"
                                            >
                                              <GroupAvatarFace avatar={avatar()} />
                                            </span>
                                          )}
                                        </Show>
                                        <span class="group-thread-root__prompt">
                                          {waitingPrompt()}
                                        </span>
                                      </span>
                                      <Icon
                                        name="arrow-right"
                                        size="sm"
                                        class="group-thread-root__arrow"
                                      />
                                    </Show>
                                  </button>
                                </div>
                              </Show>
                              <Show when={!showRow()}>
                                <div class="group-fresh-time">
                                  <time datetime={message.at}>{timeOfDay(message.at)}</time>
                                </div>
                              </Show>
                            </Show>
                            <Show when={!groupPhone()}>
                              <Show when={showReplies() || coding() !== null}>
                                <div class="msg-links msg-links--root">
                                  <Show when={showReplies()}>
                                    <Show when={summary()}>
                                      {(current) => (
                                        <button
                                          class={`group-thread-root${unread() ? " is-unread" : ""}${waitingThread() ? " is-waiting" : ""}`}
                                          type="button"
                                          data-thread-unread={unread() ? "true" : undefined}
                                          aria-label={`${replyLabel(current().thread.reply_count)} · ${t(
                                            "group.threads.openRow",
                                            {
                                              preview: plainPreview(current().thread.preview),
                                            },
                                          )}`}
                                          onClick={() => props.onOpenThread?.(message.id)}
                                        >
                                          <span class="group-thread-root__reply">
                                            <Show when={waitingThread() || unread()}>
                                              <span
                                                class={`group-thread-root__dot${waitingThread() ? " group-thread-root__dot--waiting" : ""}`}
                                                aria-hidden="true"
                                              />
                                            </Show>
                                            <Show
                                              when={groupAvatar(current().thread.latest?.author)}
                                            >
                                              {(avatar) => (
                                                <span
                                                  class="group-thread-root__avatar"
                                                  aria-hidden="true"
                                                >
                                                  <GroupAvatarFace avatar={avatar()} />
                                                </span>
                                              )}
                                            </Show>
                                            <Show when={unread()}>
                                              <span class="group-thread-root__new">
                                                {t("group.threads.newReplies")}
                                              </span>
                                            </Show>
                                            <span class="group-thread-root__count">
                                              {replyLabel(current().thread.reply_count)}
                                            </span>
                                          </span>
                                          <Show
                                            when={current().thread.latest}
                                            fallback={
                                              <Show when={unread()?.latest_preview}>
                                                {(preview) => (
                                                  <span class="group-thread-root__preview">
                                                    <span class="group-thread-root__text">
                                                      {plainPreview(preview())}
                                                    </span>
                                                  </span>
                                                )}
                                              </Show>
                                            }
                                          >
                                            {(latest) => (
                                              <span class="group-thread-root__preview">
                                                <b class="group-thread-root__author">
                                                  {latest().author.kind === "bot"
                                                    ? props.identity.botNameOf(latest().author.id)
                                                    : props.identity.userNameOf(latest().author.id)}
                                                </b>{" "}
                                                <span class="group-thread-root__text">
                                                  {plainPreview(latest().preview)}
                                                </span>
                                              </span>
                                            )}
                                          </Show>
                                        </button>
                                      )}
                                    </Show>
                                  </Show>
                                  <Show when={coding()}>
                                    {(action) => (
                                      <button
                                        class="coding-entry coding-entry--message"
                                        type="button"
                                        aria-label={action().ariaLabel}
                                        onClick={() => action().onSelect()}
                                      >
                                        <Icon name="coding" size="sm" />
                                        <span>{t("chat.coding.entry")}</span>
                                        <Icon name="chevron-right" size="sm" />
                                      </button>
                                    )}
                                  </Show>
                                </div>
                              </Show>
                            </Show>
                          </>
                        );
                      })()}
                    </Show>
                    <Show
                      when={phoneBubbleSheet() && bubbleMenuable() && bubbleMenuItems().length > 0}
                    >
                      <IconButton
                        icon="more"
                        size="sm"
                        class="chat__bubble-sheet-trigger"
                        label={t("chat.message.actions")}
                        ariaHasPopup="menu"
                        ariaExpanded={bubbleMenu()?.messageId === message.id}
                        onClick={(event) => {
                          if (bubbleMenu()?.messageId === message.id) {
                            setBubbleMenu(null);
                            return;
                          }
                          openBubbleMenu(event.currentTarget, null, true);
                        }}
                      />
                    </Show>
                  </article>
                  <Show when={bubbleMenuable()}>
                    <MessageBubbleMenu
                      messageId={message.id}
                      sheet={bubbleMenu()?.messageId === message.id && bubbleMenu()?.sheet === true}
                      open={bubbleMenu()?.messageId === message.id}
                      anchor={
                        bubbleMenu()?.messageId === message.id ? bubbleMenu()?.anchor : undefined
                      }
                      point={
                        bubbleMenu()?.messageId === message.id
                          ? (bubbleMenu()?.point ?? null)
                          : null
                      }
                      items={bubbleMenuItems()}
                      onClose={() => setBubbleMenu(null)}
                    />
                  </Show>
                  {/* The boundary the Chat's compaction left. The stream
                    still shows every Message above it, and choosing the
                    mark opens the summary that stands in for that span. */}
                  <Show when={message.compacted}>
                    <CompactionMarker summary={message.compacted_summary ?? null} />
                  </Show>
                </div>
              </>
            );
          }}
        </For>

        {/* Cards with no recorded cursor or arriving after the latest Message
            finish the stream in order. */}
        <For each={cardsTrailing()}>{renderTimelineCard}</For>

        <Show when={props.status.controlRequest()}>
          {(card) => (
            <ControlRequestCard
              botName={props.status.botName()}
              botPicture={props.bot?.picture ?? undefined}
              text={card().text}
              accepted={card().accepted}
              pending={props.controlRequestPending}
              canControl={canControl()}
              readOnly={unavailable()}
              onDecide={(takeControl) => props.onControlRequest(card().run, takeControl)}
            />
          )}
        </Show>

        {/* One waiting card at a time: the first that waits, with its place
            among the others and the way to them. */}
        <Show when={props.timeline.current()}>{currentApproval}</Show>

        <Show when={props.stopped}>{(stopped) => activityRow(stopped, true)}</Show>
        <Show when={props.status.failed()}>
          <CurrentActivity />
        </Show>

        <Show
          when={
            !props.group &&
            !unavailable() &&
            props.bot &&
            props.modelReadiness !== undefined &&
            props.modelReadiness !== "ready" &&
            !(props.modelReadiness === "model_unavailable" && props.canSwitchModel === true)
              ? { bot: props.bot, readiness: props.modelReadiness }
              : null
          }
        >
          {(blocked) => (
            <Loading fallback={null}>
              <ChatModelOnboarding
                bot={blocked().bot}
                readiness={blocked().readiness}
                account={props.account}
                privateOwnBot={props.privateOwnBot === true}
                allowPersonalProviders={props.allowPersonalProviders === true}
                personalModelDisabled={props.personalModelDisabled === true}
                hasMessages={true}
                vendors={props.vendors ?? []}
                vendorsLoading={props.vendorsLoading}
                deploymentCredit={props.deploymentCredit ?? null}
                hasDeploymentModels={props.hasDeploymentModels === true}
                deploymentModelBlocked={props.deploymentModelBlocked === true}
                quotaBannerShown={props.quotaBannerShown === true}
                billingUrl={props.billingUrl ?? null}
                billingSupportUrl={props.billingSupportUrl ?? null}
                providerBusy={props.providerBusy === true}
                providerError={props.error}
                readFailed={props.readFailed}
                onRetryWorkspace={props.onRetryWorkspace}
                onRecheckWorkspace={props.onRecheckWorkspace}
                onConnectVendor={props.onConnectVendor}
                onProvider={props.onConnectProvider}
                onPreviewProvider={props.onPreviewProvider}
                onTestProvider={props.onTestProvider}
                onOpenModelsSettings={props.onOpenModelsSettings}
              />
            </Loading>
          )}
        </Show>

        <Show when={!props.group && !unavailable() && props.justConnected}>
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
            props.credentials.find((item) => item.request === requestId) ?? null;
          return (
            <Show when={currentRequest()}>
              {(request) => {
                const bot = () => props.identity.botOf(request().bot);
                return (
                  <CredentialDialog
                    request={request()}
                    botName={bot()?.name ?? props.identity.botNameOf(request().bot)}
                    botPicture={bot()?.picture}
                    entries={props.vaultEntries}
                    pending={props.answering === requestId}
                    readOnly={unavailable() || props.retiring === true}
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
                    onSave={(req, submission) => {
                      if (submission.ephemeral) {
                        setEphemeralSubmitted((current) => ({
                          ...current,
                          [req.request]: true,
                        }));
                      }
                      props.onSaveCredential(req, submission);
                    }}
                    onSubmitReset={(id) => {
                      setEphemeralSubmitted((current) => {
                        if (!current[id]) return current;
                        const next = { ...current };
                        delete next[id];
                        return next;
                      });
                    }}
                    onGrant={props.onGrantCredential}
                    onDecline={props.onDeclineCredential}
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
    </div>
  );

  // Only work in progress stays above the composer while the reader scrolls.
  // A failure or stop belongs with the Messages, not the next draft.
  const singleLive = () =>
    singleChat() &&
    (waitingOnUser() || liveActivities().length > 0 || (props.conversationLoaded && props.canStop));
  // A failed main Run still leaves the stop for its background Subagents
  // reachable; the failure itself stays with the Messages.
  const liveShown = () =>
    props.conversationLoaded &&
    (!props.status.failed() || (singleChat() && props.canStop)) &&
    (props.group ? liveActivities().length > 0 : singleLive());
  const returnsShown = () =>
    props.timeline.returnPoint() !== null ||
    props.timeline.showLatest() ||
    props.timeline.readingNote() !== null;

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
      return stream && end ? { stream, end, conversation: props.conversationId } : null;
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
      <Show when={!props.group && returnsShown()}>
        <div class="chat__returns">
          <Show
            when={props.timeline.returnPoint() !== null}
            fallback={
              <Show when={props.timeline.showLatest()}>
                <TimelineTooltipButton
                  class="chat__return"
                  data-chat-return={props.timeline.hasNew() ? "new" : "latest"}
                  data-chat-return-state={props.timeline.hasNew() ? "new" : undefined}
                  label={
                    props.timeline.hasNew()
                      ? t("chat.follow.newMessagesAria")
                      : t("chat.follow.backToLatest")
                  }
                  onClick={() => props.timeline.goLatest()}
                >
                  <Icon name="arrow-down" size="sm" />
                  <span>
                    {props.timeline.hasNew()
                      ? t("chat.follow.newMessages")
                      : t("chat.follow.backToLatest")}
                  </span>
                </TimelineTooltipButton>
              </Show>
            }
          >
            <TimelineTooltipButton
              class="chat__return"
              data-chat-return="previous"
              label={t("chat.return.previous")}
              onClick={(event) => void props.timeline.returnToPlace(event.currentTarget)}
            >
              <Icon name="arrow-left" size="sm" />
              <span>{t("chat.return.previous")}</span>
            </TimelineTooltipButton>
            <Show when={props.timeline.hasNew()}>
              <span class="chat__returns-note" data-chat-return-state="new">
                {t("chat.follow.newMessages")}
              </span>
            </Show>
          </Show>
          <Show when={props.timeline.readingNote()}>
            {(note) => (
              <span class="chat__returns-note" role="status">
                {t(note())}
              </span>
            )}
          </Show>
        </div>
      </Show>
      <Show when={!props.group}>
        <span class="sr-only" role="status" aria-live="polite">
          {props.timeline.hasNew() ? t("chat.follow.newMessages") : ""}
        </span>
      </Show>
      <Show when={liveShown()}>
        <div class="chat__live" ref={(element) => (liveEl = element)}>
          <Show
            when={singleChat()}
            fallback={
              <For each={liveActivities()} keyed={(entry) => entry.run}>
                {(entry) => activityRow(entry)}
              </For>
            }
          >
            <Show
              when={waitingOnUser()}
              fallback={
                <Show when={liveActivities().length > 0} fallback={<WorkJobline />}>
                  <For each={liveActivities()} keyed={(entry) => entry.run}>
                    {(entry) => (
                      <div class="chat__jobline chat__jobline--activity">
                        {activityRow(entry, false, true)}
                        <JobStop />
                      </div>
                    )}
                  </For>
                </Show>
              }
            >
              <WaitJobline />
            </Show>
          </Show>
        </div>
      </Show>
    </>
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
