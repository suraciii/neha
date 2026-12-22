import type { Accessor } from "solid-js";
import {
  createEffect,
  createMemo,
  createSignal,
  For,
  Match,
  onCleanup,
  onSettled,
  Show,
  Switch,
  untrack,
} from "solid-js";
import { BotAvatar, MemberPictures } from "@/entities/bot";
import { canReadRun } from "@/pages/chat/model/runAccess";
import type {
  Approval,
  ApprovalAudienceView,
  BotPicture,
  BotTemplateStatusResult,
  Card,
  Commands,
  GroupApproval,
  Message,
  QuestionView,
  RunActivity,
  RunSummary,
  TaskView,
  ThreadSummary,
  VaultRequest,
} from "@/shared/api";
import {
  currentSpeakId,
  type SpeakFailure,
  type SpeakState,
  speakText,
  speechFailureMessageKey,
  stopSpeak,
  stopVoiceSession,
} from "@/shared/audio";
import { localSpacePage } from "@/shared/desktop";
import { locale, t } from "@/shared/i18n";
import {
  createFoldController,
  type FoldController,
  isAudienceApproval,
  type MessageDocumentGroup,
  viewCardPlainText,
} from "@/shared/lib/chat";
import { isSoloOwnerGroup } from "@/shared/lib/domain";
import { failureCodeOf, failureKey, quotaFailureKey, quotaFailureOf } from "@/shared/lib/errors";
import { dayLabel, isToday, plainPreview, timeOfDay } from "@/shared/lib/format";
import {
  type AudioPlaybackController,
  audioPlaybackToken,
  createCopyFeedback,
  createMediaQuery,
  NARROW_QUERY,
} from "@/shared/lib/interaction";
import type { BotModelReadiness } from "@/shared/lib/models";
import type { ActionTarget } from "@/shared/lib/navigation";
import { compareSeq } from "@/shared/lib/primitives";
import ActionMenu, { type ActionMenuItem } from "@/shared/ui/ActionMenu";
import Avatar from "@/shared/ui/Avatar";
import Button from "@/shared/ui/Button";
import { CardPlaceholder } from "@/shared/ui/CardPlaceholder";
import Icon, { type IconName } from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import Markdown, { markdownToClipboard } from "@/shared/ui/Markdown";
import Spinner from "@/shared/ui/Spinner";
import {
  ACTION_CARD_KIND,
  ActionBarCard,
  ApprovalCard,
  CredentialCard,
  CredentialDialog,
  GroupApprovalCard,
  INVITATION_CARD_KIND,
  InvitationCard,
  QuestionCard,
  TakeoverCard,
} from "@/widgets/answer-cards";
import MessageFiles from "@/widgets/message-files";
import { PageCard } from "@/widgets/page-viewer";
import { VIEW_CARD_KIND, ViewCard } from "@/widgets/view-card";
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
import ActivityCard from "../ActivityCard";
import AppCard from "../AppCard";
import TaskCard from "../TaskCard";
import BotTemplateCard from "./BotTemplateCard";
import ChatModelOnboarding from "./ChatModelOnboarding";
import CreatedBotCard from "./CreatedBotCard";
import { groupDocumentMessages } from "./fileGroups";
import GroupMentionText from "./GroupMentionText";
import type { ChatIdentity } from "./identity";
import type { ChatViewProps } from "./props";
import QuoteSelection from "./QuoteSelection";
import { startsAuthorRun, startsDay, startsTimeGroup } from "./rows";
import type { ChatStatusView } from "./status";
import {
  liveSuggestionsFrom,
  STATIC_SUGGESTION_KEYS,
  suggestionIcon,
  templateSuggestionsFrom,
} from "./suggestions";
import type { MessageTimelineController } from "./useMessageTimeline";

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
  | "bot"
  | "chat"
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
  | "answerableQuestions"
  | "messages"
  | "detachedMessageIds"
  | "decidingQuestion"
  | "answering"
  | "deciding"
  | "activity"
  | "activities"
  | "stopped"
  | "takeoverPending"
  | "retiring"
  | "onTakeover"
  | "onSaveCredential"
  | "onGrantCredential"
  | "onDeclineCredential"
  | "onDecide"
  | "onDecideQuestion"
  | "onAllowAll"
  | "onSend"
  | "submitting"
  | "draft"
  | "onCreatedBot"
  | "onOpenTemplateCard"
  | "publicPagesEnabled"
  | "templateLinkOf"
  | "onOpenRun"
  | "onOpenPlan"
  | "onOpenPlugins"
  | "onOpenModelsSettings"
  | "onOpenApprovalsSettings"
  | "vendors"
  | "providerBusy"
  | "error"
  | "readFailed"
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
  thread?: string;
  modelReadiness?: BotModelReadiness;
  // The live conversation owns the composer: the single Chat's jobline keeps
  // Stop and opens Run details without repeating the Dock's state words.
  voiceActive?: boolean;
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
  onOpenThread?: (thread: string) => void;
  threadSummaries?: ThreadSummary[];
  tasks?: TaskView[];
  titles?: Record<string, string>;
  onPromoteTask?: (root: Message) => void;
  onEditTask?: (task: TaskView) => void;
  onTaskChanged?: () => void;
  threadDrafts?: Record<string, string>;
  activeThread?: string | null;
  peopleEvents?: number;
  onOpenAction?: (target: ActionTarget) => Promise<string | null> | string | null;
};

type GroupAvatar =
  { kind: "bot"; name: string; picture?: BotPicture | null } | { kind: "user"; name: string };

// A pointer gets one-click actions on hover. A finger gets a single menu
// target, without capturing a press on selectable Markdown, links or code.
export function MessageActions(props: {
  compact: boolean;
  text?: string;
  onQuote?: () => void;
  summary?: RunSummary | null;
  onOpenRun?: ChatViewProps["onOpenRun"];
  // The Space's command surface, read for the voice capability. A Space that
  // predates speech synthesis never shows the read-aloud control.
  commands?: Commands;
  // Opens Settings → Models so a reader with no speech Model can add one.
  onOpenModelsSettings?: () => void;
  // The single Chat's playback registry, so a header pause reaches a reading
  // that scrolled out of the stream's view.
  playback?: AudioPlaybackController;
  botId?: string;
  botName?: string;
  messageId?: string;
  conversationId?: string;
}) {
  const copyFeedback = createCopyFeedback();
  const feedback = createMemo(() => {
    if (copyFeedback.state() === "copied")
      return { icon: "check", label: t("chat.message.copied") } as const;
    if (copyFeedback.state() === "failed")
      return { icon: "alert", label: t("chat.message.copyFailed") } as const;
    return null;
  });
  const copyLabel = () => feedback()?.label ?? t("chat.message.copy");

  // The one copy action writes both a cleaned rich-text form for Word/WPS/
  // Feishu and clean plain text for WeChat; the Markdown source stays in the
  // side menu for the readers who want it.
  const copy = () => {
    if (!props.text) return;
    const markdown = markdownToClipboard(props.text);
    void copyFeedback.copyRich(markdown.html, markdown.plain);
  };
  const copyMarkdown = () => {
    if (props.text) void copyFeedback.copy(props.text);
  };
  const runLabel = () => t("runDetails.viewProcess");
  const runDescription = () =>
    props.summary ? `${runLabel()} · ${actionCount(props.summary)}` : runLabel();
  function openRun(trigger: HTMLElement) {
    if (props.summary) props.onOpenRun?.(props.summary.run, trigger);
  }
  let menuTrigger: HTMLButtonElement;
  const processItem = (): ActionMenuItem => ({
    label: runDescription(),
    ariaLabel: runDescription(),
    icon: "clock",
    onSelect: () => openRun(menuTrigger),
  });
  const markdownItem = (): ActionMenuItem => ({
    label: t("chat.message.copyMarkdown"),
    icon: "clipboard",
    onSelect: copyMarkdown,
  });
  const textItems = (): ActionMenuItem[] => {
    const items: ActionMenuItem[] = [];
    if (props.onQuote)
      items.push({ label: t("chat.quote.whole"), icon: "quote", onSelect: props.onQuote });
    items.push(markdownItem());
    return items;
  };
  const compactItems = () => {
    const choices: ActionMenuItem[] = [];
    if (props.text) choices.push({ label: t("chat.message.copy"), icon: "copy", onSelect: copy });
    if (props.text) choices.push(...textItems());
    if (speechVisible()) {
      choices.push({
        label: speechLabel(),
        icon: speechIcon(),
        disabled: speechStatus() === "loading",
        onSelect: toggleSpeech,
      });
    }
    if (props.summary) choices.push(processItem());
    return choices;
  };

  // Reading a Bot Message aloud. One app-wide player holds the audio, so this
  // message's state follows the callbacks of the visit that started it and
  // whether the player still names this Message as its current source.
  const [speech, setSpeech] = createSignal<SpeakState | null>(null);
  let speechVisit = 0;
  let speechRoot: HTMLDivElement | undefined;
  const speechId = () => props.messageId ?? "";
  const speechCapable = () => {
    const commands = props.commands;
    if (commands && typeof commands.connectionRevision === "function") {
      commands.connectionRevision();
    }
    return typeof commands?.supportsVoiceSpeech === "function" && commands.supportsVoiceSpeech();
  };
  const speechVisible = () => props.botId !== undefined && Boolean(props.text) && speechCapable();
  const speechStatus = (): "idle" | "loading" | "playing" | "failed" => {
    const state = speech();
    if (state === null) return "idle";
    if (state.status === "loading") return "loading";
    if (state.status === "playing") {
      return currentSpeakId() === speechId() ? "playing" : "idle";
    }
    if (state.status === "failed") return "failed";
    return "idle";
  };
  const speechFailure = (): SpeakFailure | null => {
    const state = speech();
    if (state?.status !== "failed") return null;
    return state.failure ?? "network";
  };
  const speechLabel = () => {
    switch (speechStatus()) {
      case "loading":
        return t("chatActions.speech.loading");
      case "playing":
        return t("chatActions.speech.stop");
      default:
        return t("chatActions.speech.play");
    }
  };
  const speechIcon = (): IconName => {
    switch (speechStatus()) {
      case "loading":
        return "clock";
      case "playing":
        return "stop";
      case "failed":
        return "alert";
      default:
        return "play";
    }
  };
  function stopSpeech() {
    speechVisit += 1;
    setSpeech({ status: "stopped" });
    if (currentSpeakId() !== null && currentSpeakId() === speechId()) stopSpeak();
  }
  function toggleSpeech() {
    const status = speechStatus();
    if (status === "loading") return;
    if (status === "playing") {
      stopSpeech();
      return;
    }
    const text = props.text;
    if (!text || !speechVisible()) return;
    // Reading a message aloud and a live voice conversation never talk over
    // each other: starting a reading ends the voice session first.
    stopVoiceSession();
    const visit = ++speechVisit;
    setSpeech({ status: "loading" });
    speakText({
      id: speechId(),
      text,
      ...(props.botId === undefined ? {} : { botId: props.botId }),
      ...(props.messageId === undefined ? {} : { messageId: props.messageId }),
      onState: (state) => {
        if (visit !== speechVisit) return;
        setSpeech(state);
      },
    });
  }
  // Leaving the row (another Chat, a hidden stream, a removed Message) stops
  // the reading this Message started, never a reading another Message owns.
  onCleanup(() => {
    speechVisit += 1;
    if (currentSpeakId() !== null && currentSpeakId() === speechId()) stopSpeak();
  });
  onSettled(() => {
    const playback = props.playback;
    if (!playback) return;
    return playback.register({
      token: audioPlaybackToken(),
      conversation: () => props.conversationId ?? "",
      name: () => props.botName ?? t("chatActions.speech.play"),
      playing: () => speechStatus() === "playing",
      element: () => speechRoot,
      pause: () => {
        if (currentSpeakId() !== null && currentSpeakId() === speechId()) stopSpeech();
      },
    });
  });

  return (
    <div
      class="chat__bot-actions"
      ref={(element) => {
        speechRoot = element;
      }}
      data-compact={props.compact ? "true" : undefined}
      data-state={copyFeedback.state()}
    >
      <Show
        when={props.compact}
        fallback={
          <>
            <Show when={props.text}>
              <button
                class="chat__copy"
                type="button"
                aria-label={copyLabel()}
                title={copyLabel()}
                onClick={copy}
              >
                <Icon name={feedback()?.icon ?? "copy"} size="sm" />
              </button>
              <Show when={speechVisible()}>
                <button
                  class="chat__speak"
                  type="button"
                  data-state={speechStatus()}
                  aria-label={speechLabel()}
                  title={speechLabel()}
                  aria-busy={speechStatus() === "loading" ? "true" : undefined}
                  disabled={speechStatus() === "loading"}
                  onClick={toggleSpeech}
                >
                  <Icon name={speechIcon()} size="sm" />
                </button>
              </Show>
              <ActionMenu
                label={t("chat.message.actions")}
                actionClass="chat__message-menu"
                items={textItems()}
              />
            </Show>
            <Show when={props.summary}>
              <button
                class="chat__run-action"
                type="button"
                aria-haspopup="dialog"
                aria-label={runDescription()}
                title={runDescription()}
                onClick={(event) => openRun(event.currentTarget)}
              >
                {runLabel()}
              </button>
            </Show>
          </>
        }
      >
        <ActionMenu
          label={t("chat.message.actions")}
          actionClass="chat__message-menu"
          triggerIcon={feedback()?.icon}
          onTrigger={(trigger) => {
            menuTrigger = trigger;
          }}
          items={compactItems()}
        />
      </Show>
      <Show when={speechFailure()}>
        {(failure) => (
          <span class="chat__speak-status">
            <span role="status" aria-live="polite">
              {t(speechFailureMessageKey(failure()))}
            </span>
            <Show when={failure() === "no-model" && props.onOpenModelsSettings}>
              <Button variant="link" size="sm" onClick={() => props.onOpenModelsSettings?.()}>
                {t("chatActions.speech.openModels")}
              </Button>
            </Show>
          </span>
        )}
      </Show>
      <span class="sr-only" role="status" aria-live="polite">
        {feedback()?.label ?? (speechStatus() === "loading" ? t("chatActions.speech.loading") : "")}
      </span>
    </div>
  );
}

function actionCount(summary: RunSummary) {
  const count = summary.action_count;
  return t(count === 1 ? "runSummary.line.one" : "runSummary.line", { count });
}

// The complete conversation stream: Message identity and grouping, inline
// Cards, waiting and ended approvals, takeover and credential requests, and Run
// activity. It owns no page state; the timeline controller owns the row and
// scroll bookkeeping shared with the header and composer.
export default function MessageTimeline(props: MessageTimelineProps) {
  const compactActions = createMediaQuery(`${NARROW_QUERY}, (hover: none), (pointer: coarse)`);
  const unavailable = () => props.chat?.bot_usable === false;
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
  const localPromptsVisible = () =>
    props.conversationLoaded &&
    props.group == null &&
    !unavailable() &&
    props.bot != null &&
    props.draft === "" &&
    props.onSuggest !== undefined &&
    localSuggestions() !== null;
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
  // Only the Group's main Stream carries the outside-avatar reading layout.
  // A Thread keeps the timeline it already owns, and a one-to-one Chat keeps
  // its header identity and aligned bubbles.
  const groupStream = () => props.group != null && !props.thread;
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
  let streamEl: HTMLDivElement | undefined;
  let liveEl: HTMLDivElement | undefined;
  let credentialTrigger: HTMLButtonElement | undefined;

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
      const known = before.get(at);
      if (known) known.push(item);
      else before.set(at, [item]);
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
      expanded: expandedActivityRun(),
      failed: props.status.failed(),
      waiting:
        props.status.waitingForAnswer() ||
        props.status.waiting().length > 0 ||
        props.status.questionWaiting() ||
        props.status.credentialWaiting() ||
        props.status.takeover() !== null,
      stoppedRun: props.stopped?.run ?? null,
    }),
    ({ current, expanded, failed, waiting, stoppedRun }) => {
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
      const matching = current.find((entry) => entry.run === expanded);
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
    if (activities().some((entry) => entry.run === held.run)) return null;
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
    const shownByStream = props.status.failed() ? new Set(current.map((entry) => entry.run)) : null;
    const list =
      held !== null &&
      expandedActivityRun() === held.run &&
      heldAnchorId() === null &&
      !current.some((entry) => entry.run === held.run)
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
    props.status.takeover() !== null;
  const waitJobIcon = (): IconName => {
    const status = props.status;
    if (status.waitingReason() === "takeover" || status.waitingReason() === "control") {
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
    const takeover = status.takeover();
    if (takeover) candidates.push(takeover.run);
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
  // a queued Message.
  const JobStop = () => (
    <Show when={props.canStop}>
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

  const Stream = () => (
    <div
      class={`chat__stream${props.conversationLoaded ? "" : " chat__stream--loading"}${
        groupStream() ? " chat__stream--group" : ""
      }`}
      ref={(element) => {
        streamEl = element;
        props.timeline.setStream(element);
      }}
      onScroll={() => {
        props.timeline.onScroll();
        props.playback?.notifyViewport();
      }}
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
        // A retired Card's hidden row is still a row: the stream stays while
        // the app answers the host's teardown request.
        when={
          props.timeline.rows().length > 0 ||
          activities().length > 0 ||
          props.stopped !== null ||
          props.status.approvalCards().length > 0 ||
          props.credentials.length > 0 ||
          props.status.takeover() !== null
        }
        fallback={
          <Show
            when={
              props.conversationLoaded &&
              !props.group &&
              !unavailable() &&
              props.bot &&
              !localPromptsVisible() &&
              props.modelReadiness !== undefined &&
              props.modelReadiness !== "ready" &&
              // Another Model is ready to pick: the composer's own capsule is
              // the one action, so the timeline adds no card above it.
              !(props.modelReadiness === "model_unavailable" && props.canSwitchModel === true)
                ? { bot: props.bot, readiness: props.modelReadiness }
                : null
            }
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
                        />
                      </div>
                    </Show>
                  }
                >
                  {(group) => (
                    <div class="chat__empty-avatar">
                      <MemberPictures group={group()} bots={props.bots ?? []} users={props.users} />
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
              </div>
            }
          >
            {(blocked) => (
              <ChatModelOnboarding
                bot={blocked().bot}
                readiness={blocked().readiness}
                account={props.account}
                privateOwnBot={props.privateOwnBot === true}
                allowPersonalProviders={props.allowPersonalProviders === true}
                personalModelDisabled={props.personalModelDisabled === true}
                hasMessages={false}
                vendors={props.vendors ?? []}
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
            )}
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
        <For each={props.timeline.rows()}>
          {(row, index) => {
            const message = row.message;
            const previous = () => props.timeline.rows()[index() - 1]?.message;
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
            const hasBubble = () => !!message.text && !questionCard();
            // A Bot Message that records a failure keeps its raw text in the
            // record and for copying; the bubble explains it in the reader's
            // language. A truncated reply keeps its generated prose as the
            // Message, which reads as prose and is never replaced.
            const shownText = () => {
              if (!isBot() || message.run === null) return message.text;
              const runActivity = activities().find((entry) => entry.run === message.run);
              if (runActivity && !runActivity.failed) return message.text;
              // A failed Run can keep the prose its Model generated before
              // the failure. Only the failure sentence itself is replaced;
              // kept prose stays the Message it is.
              if (
                runActivity?.failed &&
                runActivity.error !== null &&
                message.text !== runActivity.error
              ) {
                return message.text;
              }
              const code =
                runActivity?.failed && runActivity.error !== null
                  ? failureCodeOf(runActivity.errorCode, runActivity.error)
                  : failureCodeOf(undefined, message.text);
              const quota = quotaFailureOf(
                runActivity?.failed ? runActivity.errorCode : undefined,
                runActivity?.failed ? runActivity.error : message.text,
              );
              if (quota !== null) {
                return t(
                  quotaFailureKey(
                    quota,
                    props.account.role === "owner" || props.account.role === "admin",
                  ),
                );
              }
              return code === null ? message.text : t(failureKey(code));
            };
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
            const author = () => props.identity.authorName(message);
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
                <For each={cardsBefore(index())}>{renderTimelineCard}</For>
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
                      <div class="chat__author-line">
                        <Show when={isBot() && !groupStream()}>
                          <BotAvatar
                            name={author()}
                            picture={props.identity.botOf(message.author.id)?.picture}
                            size="sm"
                          />
                        </Show>
                        <span class="chat__author" aria-hidden="true">
                          {author()}
                        </span>
                        <Show when={groupStream()}>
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
                              size="sm"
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
                              size="sm"
                              label={t("task.promote")}
                              onClick={() => props.onPromoteTask?.(message)}
                            />
                          </Show>
                        </div>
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
                      <Show when={groupStream() ? groupAvatar(message.author) : null}>
                        {(avatar) => (
                          <span class="chat__author-avatar" aria-hidden="true">
                            <GroupAvatarFace avatar={avatar()} />
                          </span>
                        )}
                      </Show>
                      <Show when={isBot() ? message.automation : null}>
                        {(automation) => (
                          <p class="chat__automation" role="note">
                            <Icon name="repeat" size="sm" />
                            <span>{t("chat.automation", { name: automation().name })}</span>
                          </p>
                        )}
                      </Show>
                      <Show
                        when={
                          hasBubble() ||
                          summary() ||
                          (isBot() && Boolean(viewCardPlainText(message.card)))
                        }
                      >
                        <div
                          class={`chat__bubble-row${hasBubble() ? "" : " chat__bubble-row--card-only"}`}
                        >
                          <Show when={hasBubble()}>
                            <div
                              class={`chat__bubble ${isBot() || !isOwnUser() ? "chat__bubble--bot" : "chat__bubble--user"}`}
                              data-quote-source={source() ? message.id : undefined}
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
                              <Show
                                when={isBot()}
                                fallback={
                                  <p class="chat__text">
                                    <Show
                                      when={groupStream()}
                                      fallback={quoted()?.body ?? message.text}
                                    >
                                      <GroupMentionText
                                        text={message.text}
                                        bots={groupMentionBots(message)}
                                        allBots={message.all_bots === true}
                                      />
                                    </Show>
                                  </p>
                                }
                              >
                                <Markdown text={shownText()} />
                              </Show>
                            </div>
                          </Show>
                          <Show when={isBot()}>
                            <MessageActions
                              compact={compactActions()}
                              text={hasBubble() ? message.text : viewCardPlainText(message.card)}
                              onQuote={
                                source() &&
                                props.onQuoteSelection &&
                                !props.submitting &&
                                !props.retiring &&
                                !props.voiceActive
                                  ? () =>
                                      props.onQuoteSelection?.({
                                        messageId: message.id,
                                        text: markdownToClipboard(message.text).plain.trim(),
                                      })
                                  : undefined
                              }
                              summary={summary()}
                              onOpenRun={props.onOpenRun}
                              commands={props.commands}
                              onOpenModelsSettings={props.onOpenModelsSettings}
                              playback={props.playback}
                              botId={message.author.kind === "bot" ? message.author.id : undefined}
                              botName={author()}
                              messageId={message.id}
                              conversationId={props.conversationId}
                            />
                          </Show>
                        </div>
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
                            <Match when={card().kind === VIEW_CARD_KIND}>
                              <ViewCard
                                card={card()}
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
                    <Show when={rootTask()}>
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
                          onEdit={(changed) => props.onEditTask?.(changed)}
                          onChanged={() => props.onTaskChanged?.()}
                          onOpen={
                            props.onOpenThread
                              ? (opened) => props.onOpenThread?.(opened.thread)
                              : undefined
                          }
                        />
                      )}
                    </Show>
                    <Show when={props.group ? summaries().get(message.id) : null}>
                      {(summary) => (
                        <Show
                          when={
                            summary().thread.reply_count > 0 ||
                            (props.threadDrafts?.[message.id] ?? "").trim() !== ""
                          }
                        >
                          <button
                            class="group-thread-root"
                            type="button"
                            aria-label={`${replyLabel(summary().thread.reply_count)} · ${t(
                              "group.threads.openRow",
                              {
                                preview: plainPreview(summary().thread.preview),
                              },
                            )}`}
                            onClick={() => props.onOpenThread?.(message.id)}
                          >
                            <span class="group-thread-root__reply">
                              <Show when={groupAvatar(summary().thread.latest?.author)}>
                                {(avatar) => (
                                  <span class="group-thread-root__avatar" aria-hidden="true">
                                    <GroupAvatarFace avatar={avatar()} />
                                  </span>
                                )}
                              </Show>
                              <span class="group-thread-root__count">
                                {replyLabel(summary().thread.reply_count)}
                              </span>
                            </span>
                            <Show when={summary().thread.latest}>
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
                        </Show>
                      )}
                    </Show>
                  </article>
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

        <Show when={props.status.takeover()}>
          {(card) => (
            <TakeoverCard
              botName={props.status.botName()}
              botPicture={props.bot?.picture ?? undefined}
              text={card().text}
              accepted={card().accepted}
              pending={props.takeoverPending}
              canControl={canControl()}
              readOnly={unavailable()}
              onDecide={(takeControl) => props.onTakeover(card().run, takeControl)}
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
            <ChatModelOnboarding
              bot={blocked().bot}
              readiness={blocked().readiness}
              account={props.account}
              privateOwnBot={props.privateOwnBot === true}
              allowPersonalProviders={props.allowPersonalProviders === true}
              personalModelDisabled={props.personalModelDisabled === true}
              hasMessages={true}
              vendors={props.vendors ?? []}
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

  // Observe the stream and its rows once. Playback needs the visible rect;
  // a Group also grows when a late reply count arrives or its draft wraps.
  onSettled(() => {
    const playback = props.playback;
    const element = streamEl;
    if (!element || (!playback && !groupStream())) return;
    const notify = () => playback?.notifyViewport();
    const onResize = () => {
      if (groupStream()) props.timeline.onGroupResize();
      notify();
    };
    const observed = new Set<Element>();
    const resizer = typeof ResizeObserver === "function" ? new ResizeObserver(onResize) : null;
    const syncObserved = () => {
      if (!resizer) return;
      for (const known of observed) {
        if (!known.isConnected) {
          resizer.unobserve(known);
          observed.delete(known);
        }
      }
      for (const child of [element, ...Array.from(element.children)]) {
        if (child instanceof Element && !observed.has(child)) {
          resizer.observe(child);
          observed.add(child);
        }
      }
    };
    syncObserved();
    const mutations =
      typeof MutationObserver === "function"
        ? new MutationObserver(() => {
            syncObserved();
            notify();
          })
        : null;
    mutations?.observe(element, {
      childList: true,
      subtree: true,
      attributes: true,
      attributeFilter: ["hidden", "data-open"],
    });
    window.addEventListener("resize", notify);
    return () => {
      resizer?.disconnect();
      mutations?.disconnect();
      window.removeEventListener("resize", notify);
    };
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
                <button
                  class="chat__return"
                  type="button"
                  data-chat-return={props.timeline.hasNew() ? "new" : "latest"}
                  data-chat-return-state={props.timeline.hasNew() ? "new" : undefined}
                  aria-label={
                    props.timeline.hasNew()
                      ? t("chat.follow.newMessagesAria")
                      : t("chat.follow.backToLatest")
                  }
                  title={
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
                </button>
              </Show>
            }
          >
            <button
              class="chat__return"
              type="button"
              data-chat-return="previous"
              aria-label={t("chat.return.previous")}
              title={t("chat.return.previous")}
              onClick={(event) => void props.timeline.returnToPlace(event.currentTarget)}
            >
              <Icon name="arrow-left" size="sm" />
              <span>{t("chat.return.previous")}</span>
            </button>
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
