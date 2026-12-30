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
  failureLooksLikeLostComputer,
  failureLooksLikeQueueExhausted,
  failureLooksLikeWakeTimeout,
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
import { compareSeq } from "@/shared/lib/primitives";
import Avatar from "@/shared/ui/Avatar";
import Button from "@/shared/ui/Button";
import Icon, { type IconName } from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import Markdown, { markdownToClipboard } from "@/shared/ui/Markdown";
import Spinner from "@/shared/ui/Spinner";
import Tooltip, { TooltipPopover, useTooltip } from "@/shared/ui/Tooltip";
import {
  ApprovalCard,
  ControlRequestCard,
  CredentialCard,
  CredentialDialog,
  GroupApprovalCard,
  MessageCardRenderer,
  QuestionCard,
} from "@/widgets/answer-cards";
import MessageFiles from "@/widgets/message-files";
import { PageCard } from "@/widgets/page-viewer";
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
import { canPostGroup } from "../../model/groupAuthority";
import { messageFiles } from "../../model/messages";
import { parseScreenContextMessage } from "../../model/screenContext";
import {
  deriveSkillSaveCards,
  SKILL_SAVE_CARD_KIND,
  type SkillSaveCardView,
} from "../../model/skillSave";
import { type ThreadWaiting, waitingByThread } from "../../model/threadWaiting";
import ActivityCard from "../ActivityCard";
import AppCard from "../AppCard";
import BotTemplateCard from "./BotTemplateCard";
import CreatedBotCard from "./CreatedBotCard";

const ChatModelOnboarding = lazy(() => import("./ChatModelOnboarding"));

import { useChatView } from "./context";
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
  /** Waiting decisions keyed by Thread root, computed once by ChatView. */
  waitingByThread?: ReadonlyMap<string, ThreadWaiting>;
  /** Optional one-shot vermilion cue for an eligible empty Primary Bot hero. */
  emptyAvatarCue?: BotAvatarChatCue | null;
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
  onOpenThread?: (thread: string, focus?: boolean) => void;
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
}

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
  const chat = useChatView();
  const compactActions = createMediaQuery(`${NARROW_QUERY}, (hover: none), (pointer: coarse)`);
  const unavailable = () => chat.team.chat()?.bot_usable === false;
  const canPostCard = () =>
    !unavailable() &&
    (chat.team.group()
      ? canPostGroup(chat.team.group(), chat.workspace.account())
      : Boolean(chat.team.bot()));
  const canSendCard = () =>
    canPostCard() &&
    (chat.team.group() ||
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
    card.reason === "first_use_local" &&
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
        accountId: chat.workspace.account().id,
        messages: chat.session.messages(),
        questions: chat.session.questions(),
        groupApprovals: chat.session.groupApprovals(),
        credentials: chat.session.credentials(),
      }),
  );
  // Only the Group's main Stream carries the outside-avatar reading layout.
  // A Thread keeps the timeline it already owns, and a one-to-one Chat keeps
  // its header identity and aligned bubbles.
  const groupStream = createMemo(() => chat.team.group() != null && !props.view.thread);
  // The v7 phone composition (<=900px) changes only the Group stream's
  // geometry; the wide desktop layout keeps its author line, outside portraits,
  // hover actions, and thread summary.
  const groupPhone = createMediaQuery("(max-width: 900px)");
  // On a phone, a light tap opens the bottom action sheet: in a Thread, and on
  // the Group main Stream where a fresh 0-reply topic has no other touch entry
  // point. The native long press still belongs to text selection.
  const phoneBubbleSheet = () =>
    Boolean(chat.team.group()) &&
    (props.view.thread !== undefined ? chat.chrome.mobile() === true : groupPhone());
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
      chat.workspace.commands.connectionRevision?.();
      return chat.workspace.commands.supportsOutgoingDraftEdits?.() ?? false;
    };
    return (
      <Show
        when={isAudienceApproval(approval) ? (approval as ApprovalAudienceView) : null}
        fallback={
          <ApprovalCard
            approval={approval as Approval}
            computer={chat.session.computer()}
            computers={chat.session.computers()}
            homeComputer={chat.team.bot()?.computer ?? null}
            botName={bot()?.name ?? props.status.botName()}
            botPicture={bot()?.picture ?? chat.team.bot()?.picture ?? undefined}
            group={!soloGroup() && !!chat.team.group()}
            pending={false}
            readOnly={unavailable()}
            draftEditable={draftEditable()}
            onOpenApprovalsSettings={chat.actions.onOpenApprovalsSettings}
            onDecide={chat.session.onDecide}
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
      return id !== null && !chat.session.credentials().some((item) => item.request === id);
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
        group={!!chat.team.group()}
        entries={chat.session.vaultEntries()}
        pending={chat.session.answering() === request.request}
        readOnly={unavailable() || chat.chrome.retiring() === true}
        submittedEphemeral={ephemeralSubmitted()[request.request] === true}
        onOpen={(trigger) => {
          credentialTrigger = trigger;
          setOpenCredentialId(request.request);
        }}
        onSave={chat.session.onSaveCredential}
        onGrant={chat.session.onGrantCredential}
        onDecline={chat.session.onDeclineCredential}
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
              props.status
                .waiting()
                .every(
                  (card) =>
                    (!("reason" in card) || card.reason !== "cross_computer_pivot") &&
                    !("outgoing_draft" in card && card.outgoing_draft != null),
                )
            }
            pending={chat.session.deciding() === approval().approval}
            readOnly={unavailable()}
            draftEditable={draftEditable()}
            onOpenApprovalsSettings={chat.actions.onOpenApprovalsSettings}
            stack={props.status.waiting()}
            position={props.timeline.position()}
            onDecide={chat.session.onDecide}
            onNavigate={(step) => props.timeline.show(step)}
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
            canAnswer={
              card().can_answer && canPostGroup(chat.team.group(), chat.workspace.account())
            }
            pending={chat.session.deciding() === card().approval}
            draftEditable={draftEditable()}
            onDecide={(approval, allow, outgoingDraft) =>
              chat.session.onDecide(approval, allow, false, outgoingDraft)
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
        viewerIsAdmin={
          chat.workspace.account().role === "owner" || chat.workspace.account().role === "admin"
        }
        billingSupportUrl={props.view.billingSupportUrl}
        failed={!stopped && props.status.failed()}
        stopped={stopped}
        hasReply={hasReply(run())}
        showBot={!!chat.team.group()}
        jobline={jobline}
        voiceJobline={voiceJobline()}
        onOpenSettingsModels={
          chat.actions.onOpenModelsSettings
            ? () => chat.actions.onOpenModelsSettings?.(bot()?.model ?? "__default__")
            : undefined
        }
        onContinue={
          !chat.chrome.retiring() &&
          !chat.team.group() &&
          !unavailable() &&
          chat.team.bot() &&
          !props.status.questionWaiting() &&
          (props.view.modelReadiness === undefined || props.view.modelReadiness === "ready")
            ? () => props.actions.onSend(t("chat.activity.continuePrompt"), [])
            : !chat.chrome.retiring() &&
                chat.team.group() &&
                !props.actions.onOpenThread &&
                canPostGroup(chat.team.group(), chat.workspace.account()) &&
                !props.status.questionWaiting() &&
                bot()
              ? () => {
                  const target = bot();
                  if (!target) return;
                  return props.actions.onSend(
                    `@${target.name} ${t("chat.activity.continuePrompt")}`,
                    [],
                    {
                      mentions: [target.id],
                    },
                  );
                }
              : undefined
        }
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
    <For each={activities()} keyed={(entry) => entry.run}>
      {(entry) => activityRow(entry)}
    </For>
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
    if (!group) return question.acting === chat.workspace.account().id;
    const answerable = chat.session.answerableQuestions();
    return (
      canPostGroup(group, chat.workspace.account()) &&
      (answerable === undefined || answerable[question.question] !== undefined)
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

  // The single Chat's jobline: the one row above the composer that says what
  // the work is and, when the Run can be stopped, offers Stop. A Group keeps
  // its own header Stop and live strip.
  const singleChat = () => !chat.team.group();
  const voiceJobline = () => props.view.voiceActive === true;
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
    typeof run === "string" &&
    run !== "" &&
    canReadRun(chat.session.messages(), chat.workspace.account().id, run);
  const waitJobRun = (): string | null => {
    const status = props.status;
    const candidates: (string | null | undefined)[] = [chat.session.waitingRun()];
    const controlRequest = status.controlRequest();
    if (controlRequest) candidates.push(controlRequest.run);
    for (const approval of status.chatApprovalsWaiting()) {
      if ("run" in approval) candidates.push(approval.run);
    }
    for (const question of Object.values(chat.session.questions())) {
      if (
        question.acting === chat.workspace.account().id &&
        !question.decision &&
        !question.expired &&
        !question.closed
      ) {
        candidates.push(question.run);
      }
    }
    for (const request of chat.session.credentials()) {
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
    <Show when={chat.session.canStop() && !props.view.composerStop}>
      <span class="chat__job-pipe" aria-hidden="true" />
      <IconButton
        class="chat__stop chat__job-stop"
        icon="stop"
        size="sm"
        label={
          chat.session.stopping()
            ? t("chat.stopping")
            : t("chat.stop.aria", { name: props.status.title() })
        }
        title={chat.session.stopping() ? t("chat.stopping") : t("chat.stop")}
        loading={chat.session.stopping()}
        disabled={chat.session.stopping()}
        onClick={() => chat.session.onStop?.()}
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
            onClick={(event) => chat.actions.onOpenRun?.(run(), event.currentTarget)}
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
      class={`chat__stream${chat.session.conversationLoaded() ? "" : " chat__stream--loading"}${
        groupStream() ? " chat__stream--group" : ""
      }`}
      ref={(element) => {
        streamEl = element;
        setStreamElement(element);
        props.timeline.setStream(element);
      }}
      onScroll={onStreamScroll}
    >
      <Show when={singleChat() && props.actions.onQuoteSelection}>
        {(take) => (
          <QuoteSelection
            root={() => streamEl}
            conversationId={chat.session.conversationId()}
            disabled={chat.chrome.retiring() || chat.session.submitting() || props.view.voiceActive}
            onQuote={take()}
          />
        )}
      </Show>
      <Show when={!chat.session.conversationLoaded()}>
        <div class="chat__loading" role="status">
          {t("chat.loading")}
        </div>
      </Show>
      <Show
        when={props.timeline.hasContent()}
        fallback={
          <Show when={!props.view.hideEmpty} fallback={null}>
            <Show
              when={props.view.emptyOnboarding ?? null}
              fallback={
                <div
                  class={`chat__empty${chat.team.bot() && !chat.team.group() && !unavailable() ? " chat__empty--bot" : ""}`}
                >
                  <Show
                    when={chat.team.group()}
                    fallback={
                      <Show when={chat.team.bot() || unavailable()}>
                        <div class="chat__empty-avatar">
                          <BotAvatar
                            name={props.status.title()}
                            size="lg"
                            picture={chat.team.bot()?.picture ?? chat.team.chat()?.bot_picture}
                            chatCue={props.view.emptyAvatarCue ?? null}
                          />
                        </div>
                      </Show>
                    }
                  >
                    {(group) => (
                      <div class="chat__empty-avatar">
                        <MemberPictures
                          group={group()}
                          bots={chat.team.bots() ?? []}
                          users={chat.workspace.users()}
                        />
                      </div>
                    )}
                  </Show>
                  {/* A Chat whose Bot left the Space keeps its pictures and the
                    notice under the stream; a "Say hello" prompt would invite a
                    Message the Chat cannot send. */}
                  <Show when={!unavailable()}>
                    <h2>
                      {chat.team.group()
                        ? t("group.empty.conversation", {
                            name: chat.team.group()?.name ?? "",
                          })
                        : chat.session.conversationLoaded() && chat.team.bot()
                          ? t("chat.empty.title", { name: props.status.title() })
                          : t("chat.opening")}
                    </h2>
                    <Show
                      when={
                        chat.session.conversationLoaded() && chat.team.bot() && !chat.team.group()
                      }
                    >
                      <p class="chat__empty-greeting">{t("chat.empty.greeting")}</p>
                    </Show>
                    <Show
                      when={
                        chat.session.conversationLoaded() &&
                        chat.team.bot() &&
                        !chat.team.group() &&
                        chat.team.bot()?.owner !== chat.workspace.account().id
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
                        chat.session.conversationLoaded() &&
                        chat.team.bot() &&
                        !chat.team.group() &&
                        (chat.team.skippedTemplatePlugins()?.length ?? 0) > 0
                      }
                    >
                      <p class="chat__empty-note" data-imported-skipped-plugins>
                        {t("chat.empty.skippedPlugins", {
                          plugins: (chat.team.skippedTemplatePlugins() ?? []).join(", "),
                        })}
                      </p>
                    </Show>
                    <Show
                      when={
                        chat.session.conversationLoaded() &&
                        chat.team.bot() &&
                        !chat.team.group() &&
                        props.view.justConnected
                      }
                    >
                      <p class="chat__empty-ready" role="status">
                        {t("chat.onboarding.ready")}
                      </p>
                    </Show>
                  </Show>
                  <Show
                    when={
                      props.actions.onSuggest &&
                      chat.team.bot() &&
                      !chat.team.group() &&
                      !unavailable() &&
                      chat.session.conversationLoaded() &&
                      chat.session.draft() === ""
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
                            onClick={() => props.actions.onSuggest?.(text)}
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
                      chat.session.conversationLoaded() &&
                      chat.team.bot()?.primary === true &&
                      chat.session.messages().length === 0 &&
                      !chat.team.group() &&
                      channelsEnabled(chat.workspace.featureFlags() ?? {}) &&
                      chat.actions.onOpenChannels !== undefined
                    }
                  >
                    <Button
                      variant="link"
                      size="sm"
                      class="chat__channels-link"
                      onClick={() => chat.actions.onOpenChannels?.()}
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
                    account={chat.workspace.account()}
                    privateOwnBot={props.view.privateOwnBot === true}
                    allowPersonalProviders={props.view.allowPersonalProviders === true}
                    personalModelDisabled={props.view.personalModelDisabled === true}
                    hasMessages={false}
                    vendors={chat.workspace.vendors() ?? []}
                    vendorsLoading={chat.workspace.vendorsLoading()}
                    deploymentCredit={props.view.deploymentCredit ?? null}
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
              {chat.session.loadingEarlierMessages() ? t("common.working") : t("chat.loadEarlier")}
            </Button>
          </div>
        </Show>
        <For each={visibleRows()}>
          {(row, index) => {
            const message = row.message;
            const position = () => rowPositions().get(message.id) ?? -1;
            // The row directly above this visible one: a hidden terminal
            // Skill save row is not drawn, so the day/time grouping and
            // author run read the stream as the reader sees it. A memo keeps
            // an appended Message from waking every earlier row's grouping
            // when the visible array is new but its neighbor is unchanged.
            const previous = createMemo(() => {
              const at = index();
              return at > 0 ? visibleRows()[at - 1]?.message : undefined;
            });
            const newDay = () => {
              const before = previous();
              return !before || startsDay(before, message);
            };
            // A time group opens a span of Messages under one centred time.
            // The day's first Message opens the day and its first group; a
            // lull since the last Message opens another, so a long
            // conversation reads as a few spans, not one endless run.
            const newGroup = () => {
              const before = previous();
              return !before || startsTimeGroup(before, message);
            };
            const isBot = () => message.author.kind === "bot";
            const anchorsHeld = () => heldAnchorId() === message.id;
            const createdBots = () =>
              isBot() && chat.team.onCreatedBot ? message.run_summary?.created_bots : undefined;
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
              if (chat.team.group() || !isBot() || message.run === null) return false;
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
              if (failureLooksLikeWakeTimeout(failure)) {
                return t("chat.activity.wakeTimeout");
              }
              if (failureLooksLikeLostComputer(failure)) {
                return t("chat.activity.lostComputer");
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
                    chat.workspace.account().role === "owner" ||
                      chat.workspace.account().role === "admin",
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
                chat.session.submitting() ||
                chat.session.busy() ||
                chat.chrome.retiring() ||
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
              const group = chat.team.group();
              if (group) {
                if (group.archived === true || !canPostGroup(group, chat.workspace.account())) {
                  return null;
                }
                const botInGroup = group.members.some(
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
              const threadTarget = !props.view.thread
                ? (message.thread_id ?? message.reply_to ?? message.id)
                : undefined;
              const groupRoute = (keepInThread: boolean) =>
                chat.team.group()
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
                  text: chat.team.group() ? `@${botName} ${prompt}` : prompt,
                  route: groupRoute(true),
                };
              }
              const prev = previous();
              const canRetryPrev =
                message.automation == null &&
                !(chat.team.group() && !props.view.thread) &&
                prev !== undefined &&
                (message.reply_to == null || message.reply_to === prev.id) &&
                ((prev.runs?.length ?? 0) === 0 || (prev.runs ?? []).includes(message.run)) &&
                prev.author.kind === "user" &&
                prev.author.id === chat.workspace.account().id &&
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
                text: chat.team.group() ? `@${botName} ${prompt}` : prompt,
                route: groupRoute(true),
              };
            });
            const summary = () => {
              const entry = message.run_summary;
              if (!isBot() || !entry?.has_details || !chat.actions.onOpenRun) return null;
              return canReadRun(chat.session.messages(), chat.workspace.account().id, entry.run)
                ? entry
                : null;
            };
            const rootTask = createMemo(() =>
              chat.team.group() && isRoot()
                ? props.view.tasks?.find((task) => task.root_message === message.id)
                : undefined,
            );
            const isOwnUser = () =>
              message.author.kind === "user" && message.author.id === chat.workspace.account().id;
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
                message.chat === chat.session.conversationId() &&
                message.author.kind === "bot" &&
                message.author.id === chat.team.chat()?.bot &&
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
                  props.actions.onQuoteSelection &&
                  !chat.session.submitting() &&
                  !chat.chrome.retiring() &&
                  !props.view.voiceActive
                  ? () =>
                      props.actions.onQuoteSelection?.({
                        messageId: message.id,
                        text: markdownToClipboard(message.text).plain.trim(),
                      })
                  : undefined;
              },
              get summary() {
                return summary();
              },
              get onOpenRun() {
                return chat.actions.onOpenRun;
              },
              get commands() {
                return chat.workspace.commands;
              },
              get onOpenModelsSettings() {
                return chat.actions.onOpenModelsSettings;
              },
              get playback() {
                return props.view.playback;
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
                return chat.session.conversationId();
              },
              get plainCopy() {
                return !isBot();
              },
            });
            const bubbleMenuItems = () =>
              messageBubbleMenuItems(
                {
                  grouped: chat.team.group() != null,
                  bot: isBot(),
                  root: isRoot(),
                  hasTask: rootTask() !== undefined,
                  canPost: chat.team.group()
                    ? canPostGroup(chat.team.group(), chat.workspace.account())
                    : false,
                  canTrackFromChat: props.view.canTrackFromChat === true && !chat.team.group(),
                  hideReply: props.view.hideReply === true,
                  author: author(),
                  reply: () => props.actions.onReply(message),
                  promote: () => props.actions.onPromoteTask?.(message),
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
              isBot() || Boolean(chat.team.group()) || props.view.canTrackFromChat === true;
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
              return !before || startsAuthorRun(before, message);
            };
            // The row is kept attached, in its place, while its app answers
            // the teardown request; it is only hidden, never moved, because a
            // moved iframe resets the document the app is running in. A view
            // the page is retiring hides and closes every app row the same
            // way: the page keeps the frame alive until the app answers.
            const hidden = () => chat.chrome.retiring() === true || props.timeline.retiringRow(row);
            const codingEntry = () => props.view.codingAction?.(message) ?? null;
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
              if (chat.team.group() && startsRun()) parts.push("chat-row--author-change");
              if (chat.team.group() && summaries().has(message.id)) parts.push("chat-row--root");
              if (chat.team.group() && props.view.activeThread === message.id)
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
                    <Show when={chat.team.group()}>
                      <div
                        class={`chat__author-line${groupStream() && isOwnUser() ? " chat__author-line--own" : ""}`}
                      >
                        <Show
                          when={
                            isBot() &&
                            !groupStream() &&
                            !(props.view.thread !== undefined && chat.chrome.mobile() === true)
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
                            (props.view.thread !== undefined &&
                              chat.chrome.mobile() === true &&
                              !isOwnUser())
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
                            (props.view.thread !== undefined && chat.chrome.mobile() === true)
                          }
                        >
                          <time class="chat__author-time" datetime={message.at}>
                            {timeOfDay(message.at)}
                          </time>
                        </Show>

                        {/* Keep the actions on the inner side of the author, so
                          revealing them never shifts the author or time. */}
                        <div class="chat__turn-actions">
                          <Show when={!props.view.hideReply}>
                            <IconButton
                              class="chat__reply"
                              icon="message"
                              size="xs"
                              label={t("group.reply.to", { name: author() })}
                              onClick={() => props.actions.onReply(message)}
                            />
                          </Show>
                          <Show
                            when={
                              isRoot() &&
                              rootTask() === undefined &&
                              canPostGroup(chat.team.group()!, chat.workspace.account())
                            }
                          >
                            <IconButton
                              icon="kanban"
                              size="xs"
                              label={t("task.promote")}
                              onClick={() => props.actions.onPromoteTask?.(message)}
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
                    <Show when={chat.team.group() ? message.handoff : null}>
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
                          <Show when={!chat.team.group() && !isBot() && hasBubble()}>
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
                                  files={chat.session.files()}
                                  enhanced={!chat.team.group()}
                                  messageId={message.id}
                                  chatId={chat.session.conversationId()}
                                  fold={foldController()}
                                  documentGroups={documentGroups().byMessage.get(message.id)}
                                  playback={props.view.playback}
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
                              disabled={chat.session.submitting() || retryingRun()}
                              onClick={() => {
                                if (retryingRun()) return;
                                setRetryingRun(true);
                                const nextAction = action();
                                void Promise.resolve(
                                  props.actions.onSend(nextAction.text, [], nextAction.route),
                                )
                                  .then((outcome) => {
                                    if (
                                      outcome === "sent" &&
                                      chat.team.group() &&
                                      !props.view.thread &&
                                      nextAction.route?.thread
                                    ) {
                                      props.actions.onOpenThread?.(nextAction.route.thread, false);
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
                                onOpen={(destination) =>
                                  chat.team.onCreatedBot?.(bot(), destination)
                                }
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
                              files={chat.session.files()}
                              enhanced={!chat.team.group()}
                              messageId={message.id}
                              chatId={chat.session.conversationId()}
                              fold={foldController()}
                              documentGroups={documentGroups().byMessage.get(message.id)}
                              playback={props.view.playback}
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
                              files={chat.session.files()}
                              enhanced={!chat.team.group()}
                              messageId={message.id}
                              chatId={chat.session.conversationId()}
                              fold={foldController()}
                              documentGroups={documentGroups().byMessage.get(message.id)}
                              playback={props.view.playback}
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
                          <Switch
                            fallback={
                              <MessageCardRenderer
                                card={card()}
                                messageId={message.id}
                                files={chat.session.files()}
                                tasks={props.view.tasks}
                                groups={chat.workspace.groups()}
                                boards={chat.workspace.boards()}
                                onOpenTaskRef={chat.actions.onOpenTaskRef}
                                onOpenPage={props.actions.onOpenPage}
                                onOpenAction={chat.actions.onOpenAction}
                                peopleEvents={chat.workspace.peopleEvents()}
                                liveTaskOf={props.view.liveTaskOf}
                                canPromote={canPostCard()}
                                onSend={
                                  canSendCard() ? (text) => sendFromCard(message, text) : undefined
                                }
                                onPrompt={
                                  canSendCard() && !(chat.team.group() && props.view.activeThread)
                                    ? (props.actions.onPrompt ?? props.actions.onSuggest)
                                    : undefined
                                }
                              />
                            }
                          >
                            <Match when={card().kind === "app"}>
                              <AppCard
                                card={card()}
                                file={cardFile(chat.session.files(), card().file)}
                                message={message.id}
                                conversation={cardConversation(message)}
                                commands={chat.workspace.commands}
                                onSend={(text) => sendFromCard(message, text)}
                                onOpenPlugins={chat.actions.onOpenPlugins}
                                closing={hidden()}
                                onClosed={() => props.timeline.removeRow(row)}
                              />
                            </Match>
                            <Match when={card().kind === "page"}>
                              <PageCard
                                card={card()}
                                commands={chat.workspace.commands}
                                pageEvents={chat.workspace.pageEvents()}
                                onOpen={props.actions.onOpenPage}
                              />
                            </Match>
                            <Match when={card().kind === BOT_TEMPLATE_CARD_KIND}>
                              <BotTemplateCard
                                card={card()}
                                status={templateCardState(message, card()).status}
                                action={templateCardState(message, card()).action}
                                templateLink={templateLinkStateFor(message).link}
                                onViewDetails={(reference) =>
                                  chat.team.onOpenTemplateCard?.(
                                    reference,
                                    message.author.kind === "bot"
                                      ? message.author.id
                                      : (chat.team.bot()?.id ?? ""),
                                    templateCardState(message, card()).status,
                                  )
                                }
                              />
                            </Match>
                            <Match when={card().kind === SKILL_SAVE_CARD_KIND}>
                              <SkillSaveCard
                                card={card()}
                                view={skillSave()}
                                commands={chat.workspace.commands}
                                onRefreshConversation={chat.session.onRefreshConversation}
                              />
                            </Match>
                            <Match
                              when={card().kind === "question" ? (card().question ?? null) : null}
                            >
                              {(id) => {
                                const question = () =>
                                  chat.session.questions()[id()] ?? {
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
                                    viewer={chat.workspace.account().id}
                                    // A one-to-one Chat decides a plain choice
                                    // from the row the reader presses. A Group
                                    // stream keeps Send: its answer speaks for
                                    // the reader to everyone in the Group.
                                    direct={!chat.team.group()}
                                    canAnswer={canAnswerQuestion(question())}
                                    actingName={props.identity.userNameOf(question().acting)}
                                    pending={
                                      chat.session.decidingQuestion() === question().question
                                    }
                                    closed={question().closed === true}
                                    readOnly={unavailable()}
                                    onDecide={chat.session.onDecideQuestion}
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
                        chat.team.group() &&
                        props.view.thread !== undefined &&
                        chat.chrome.mobile() === true &&
                        isOwnUser() &&
                        hasBubble()
                      }
                    >
                      <time class="thread-self-time" datetime={message.at}>
                        {timeOfDay(message.at)}
                      </time>
                    </Show>
                    <Show
                      when={
                        (!chat.team.group() || props.view.thread !== undefined) &&
                        codingEntry() !== null
                      }
                    >
                      <Show
                        when={props.view.thread !== undefined && chat.chrome.mobile() === true}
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
                    <Show when={chat.team.group() && props.view.thread === undefined}>
                      {(() => {
                        const summary = () => summaries().get(message.id);
                        const unread = () => chat.session.unreadThreads()?.[message.id];
                        const draft = () =>
                          (chat.session.threadDrafts()?.[message.id] ?? "").trim() !== "";
                        const replyCount = () => summary()?.thread.reply_count ?? 0;
                        // A settled topic draws its row once it has replies, a
                        // draft, or unread replies. A running or waiting topic
                        // draws one while live even if the summary has not landed yet.
                        const showReplies = () =>
                          summary() !== undefined &&
                          (replyCount() > 0 || draft() || unread() !== undefined);
                        const waiting = () => waitingThreadMap().get(message.id);
                        const liveCoding = () => props.view.codingThread?.(message.id) ?? null;
                        const runningCoding = () => liveCoding()?.running ?? 0;
                        const isWaiting = () =>
                          waiting() !== undefined ||
                          props.view.waitingThreadIds?.has(message.id) === true ||
                          summary()?.status === "waiting";
                        const isRunning = () =>
                          !isWaiting() && (summary()?.status === "working" || runningCoding() > 0);
                        const isFailed = () =>
                          !isWaiting() &&
                          !isRunning() &&
                          (summary()?.status === "failed" || rootTask()?.state === "failed");
                        const state = (): "settled" | "running" | "waiting" | "failed" =>
                          isWaiting()
                            ? "waiting"
                            : isRunning()
                              ? "running"
                              : isFailed()
                                ? "failed"
                                : "settled";
                        const showRow = () =>
                          showReplies() || isWaiting() || isRunning() || isFailed();
                        const waitingPrompt = () => {
                          if (!isWaiting()) return null;
                          return (
                            (
                              waiting()?.prompt ||
                              plainPreview(summary()?.thread.latest?.preview ?? "")
                            ).trim() || t("chat.waiting.short")
                          );
                        };
                        const rowCountLabel = () => {
                          if (replyCount() === 0 && !draft() && state() === "running") {
                            return t("chat.working");
                          }
                          if (!summary() && state() === "waiting") return t("chat.waiting.short");
                          if (replyCount() === 0 && !draft() && state() === "failed") {
                            return t("chat.failed");
                          }
                          return replyLabel(replyCount());
                        };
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
                        // A zero-reply working or failed topic already carries
                        // its state word; do not print it a second time beside
                        // the state mark.
                        const rowCountLabelVisible = () => {
                          const label = rowCountLabel();
                          if (state() === "failed" && label === t("chat.failed")) return false;
                          if (state() === "running" && label === t("chat.working")) return false;
                          return true;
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
                                    onClick={() => props.actions.onOpenThread?.(message.id)}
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
                                            <Show when={state() === "failed"}>
                                              <span
                                                class="group-thread-root__dot group-thread-root__dot--failed"
                                                aria-hidden="true"
                                              />
                                              <span class="group-thread-root__failed">
                                                {t("chat.failed")}
                                              </span>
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
                              <Show when={showRow()}>
                                <div class="msg-links msg-links--root">
                                  <button
                                    class={`group-thread-root${unread() ? " is-unread" : ""}`}
                                    type="button"
                                    data-thread-state={state()}
                                    data-thread-unread={unread() ? "true" : undefined}
                                    aria-label={rowLabel()}
                                    onClick={() => props.actions.onOpenThread?.(message.id)}
                                  >
                                    <Show
                                      when={state() === "waiting"}
                                      fallback={
                                        <>
                                          <span class="group-thread-root__reply">
                                            <Show when={state() === "failed"}>
                                              <span
                                                class="group-thread-root__dot group-thread-root__dot--failed"
                                                aria-hidden="true"
                                              />
                                            </Show>
                                            <Show when={unread() && state() !== "failed"}>
                                              <span
                                                class="group-thread-root__dot group-thread-root__dot--unread"
                                                aria-hidden="true"
                                              />
                                            </Show>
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
                                            <Show when={state() === "failed"}>
                                              <span class="group-thread-root__failed">
                                                {t("chat.failed")}
                                              </span>
                                            </Show>
                                            <Show when={rowCountLabelVisible()}>
                                              <span class="group-thread-root__count">
                                                {rowCountLabel()}
                                              </span>
                                            </Show>
                                            <Show when={summary() && state() !== "running"}>
                                              <span class="group-thread-root__time">
                                                · {rowTime()}
                                              </span>
                                            </Show>
                                          </span>
                                          <Show when={state() === "running"}>
                                            <span class="group-thread-root__live">
                                              <span class="thread-pulse" aria-hidden="true" />
                                              <span class="group-thread-root__work">
                                                {t("chat.working")}
                                              </span>
                                              <Show when={runningCoding() > 0}>
                                                <span class="group-thread-root__qty">
                                                  <Icon name="coding" size="sm" />
                                                  <span>×{runningCoding()}</span>
                                                </span>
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
                                        <span
                                          class="group-thread-root__dot group-thread-root__dot--waiting"
                                          aria-hidden="true"
                                        />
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
              botPicture={chat.team.bot()?.picture ?? undefined}
              text={card().text}
              accepted={card().accepted}
              pending={chat.session.controlRequestPending()}
              canControl={canControl()}
              readOnly={unavailable()}
              onDecide={(takeControl) => chat.session.onControlRequest(card().run, takeControl)}
            />
          )}
        </Show>

        {/* One waiting card at a time: the first that waits, with its place
            among the others and the way to them. */}
        <Show when={props.timeline.current()}>{currentApproval}</Show>

        <Show when={chat.session.stopped()}>{(stopped) => activityRow(stopped, true)}</Show>
        <Show when={props.status.failed()}>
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
                    onSave={(req, submission) => {
                      if (submission.ephemeral) {
                        setEphemeralSubmitted((current) => ({
                          ...current,
                          [req.request]: true,
                        }));
                      }
                      chat.session.onSaveCredential(req, submission);
                    }}
                    onSubmitReset={(id) => {
                      setEphemeralSubmitted((current) => {
                        if (!current[id]) return current;
                        const next = { ...current };
                        delete next[id];
                        return next;
                      });
                    }}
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
    </div>
  );

  // Only work in progress stays above the composer while the reader scrolls.
  // A failure or stop belongs with the Messages, not the next draft.
  const singleLive = () =>
    singleChat() &&
    (waitingOnUser() ||
      liveActivities().length > 0 ||
      (chat.session.conversationLoaded() && chat.session.canStop()));
  // A failed main Run still leaves the stop for its background Subagents
  // reachable; the failure itself stays with the Messages.
  const liveShown = () =>
    chat.session.conversationLoaded() &&
    (!props.status.failed() || (singleChat() && chat.session.canStop())) &&
    (chat.team.group() ? liveActivities().length > 0 : singleLive());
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
      <Show when={!chat.team.group() && returnsShown()}>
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
      <Show when={!chat.team.group()}>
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
