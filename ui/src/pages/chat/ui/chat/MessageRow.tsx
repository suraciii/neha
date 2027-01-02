import type { Accessor } from "solid-js";
import {
  createEffect,
  createMemo,
  createSignal,
  For,
  Match,
  onCleanup,
  Show,
  Switch,
  untrack,
} from "solid-js";
import { BotAvatar } from "@/entities/bot";
import { createDiagramLightbox } from "@/entities/file";
import { canReadRun } from "@/pages/chat/model/runAccess";
import type { Message, QuestionView, WorkPlanSummary } from "@/shared/api";
import { locale, t } from "@/shared/i18n";
import { cardPlainText } from "@/shared/lib/chat";
import { summonActionLabel } from "@/shared/lib/domain";
import { localizedFailureCopy, messageFor } from "@/shared/lib/errors";
import { dateTimeLabel, dayLabel, escapeControls, isToday, timeOfDay } from "@/shared/lib/format";
import {
  isContextMenuKey,
  shouldYieldLongPress,
  shouldYieldToNativeContextMenu,
} from "@/shared/lib/interaction";
import Avatar from "@/shared/ui/Avatar";
import Button from "@/shared/ui/Button";
import Icon from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import Markdown, { InlineEntityText, markdownToClipboard } from "@/shared/ui/Markdown";
import Tooltip from "@/shared/ui/Tooltip";
import { MessageCardRenderer, QuestionCard, type TaskListCardInput } from "@/widgets/answer-cards";
import MessageFiles from "@/widgets/message-files";
import { PageCard } from "@/widgets/page-viewer";
import { BOT_TEMPLATE_CARD_KIND } from "../../model/botTemplate";
import { cardFile } from "../../model/cards";
import { readChatQuote } from "../../model/chatQuote";
import { canPostGroup } from "../../model/groupAuthority";
import { messageFiles } from "../../model/messages";
import { parseScreenContextMessage } from "../../model/screenContext";
import { SKILL_SAVE_CARD_KIND } from "../../model/skillSave";
import AppCard from "../AppCard";
import BotTemplateCard from "./BotTemplateCard";
import CreatedBotCard from "./CreatedBotCard";
import { repeatedTransientFailureAt } from "./failureConvergence";
import GroupMentionText from "./GroupMentionText";
import { GroupAvatarFace, GroupThreadRootBar, groupThreadRootState } from "./GroupThreadRootBar";
import { canGroupContinue } from "./groupContinuation";
import MessageBubbleMenu, { type MessageSheetModel } from "./MessageBubbleMenu";
import MessageCardSlot from "./MessageCardSlot";
import type {
  MessageRowStream,
  MessageTimelineActions,
  MessageTimelineView,
} from "./MessageTimeline";
import {
  createMessageActionsController,
  type GroupActionFacts,
  GroupBylineActions,
  type GroupBylineFacts,
  GroupContinuedActions,
  groupBylineMenuItems,
  groupSheetMoreItems,
  groupSheetQuickItems,
  MessageActionStatus,
  MessageActions,
  messageBubbleMenuItems,
} from "./messageActions";
import { messageCodeBlocks, messageCodeText, messageExcerpt } from "./messageText";
import {
  bubbleFailureCode,
  bubbleTransientRetryEligible,
  canRetryPreviousUserMessage,
  failedActivityCarriesErrorFor,
  failureOnlyMessage,
} from "./recoveryActions";
import type { ChatRow } from "./rows";
import { dmDayLabel, dmTimeDivider, startsAuthorRun, startsDay, startsTimeGroup } from "./rows";
import SkillSaveCard from "./SkillSaveCard";
import { CompactionMarker, TimelineTooltipButton } from "./TimelineBits";

// One Message row in the stream: its day/time grouping, author and bubble,
// inline Cards, approvals, retries, Thread root bar, and context menu. The
// stream owns the row list, card placement, and scroll anchor; the row reads
// the shared Conversation/workspace state from the Chat context and its
// stream-specific helpers from the stream port.
export default function MessageRow(props: {
  row: ChatRow;
  index: Accessor<number>;
  view: MessageTimelineView;
  actions: MessageTimelineActions;
  stream: MessageRowStream;
}) {
  const stream = props.stream;
  const {
    activities,
    activityIndex,
    activityRow,
    anchoredHeld,
    bubbleMenu,
    canAnswerQuestion,
    canPostCard,
    canSendCard,
    cardConversation,
    cardsBefore,
    chat,
    compactActions,
    dm,
    dmNarrow,
    docContinuation,
    documentGroups,
    firstUnreadMessageId,
    foldController,
    groupAvatar,
    groupMentionBots,
    groupMentionUsers,
    groupNarrow,
    groupPhone,
    groupStream,
    groupTouch,
    heldAnchorId,
    identity,
    messageMenuAnchor,
    replyLabel,
    retryingRun,
    rowPositions,
    sendFromCard,
    setBubbleMenu,
    setOpenCredentialId,
    setRetryingRun,
    skillSaveCards,
    status,
    summaries,
    articleSheetOpeners,
    templateCardState,
    templateLinkStateFor,
    threadTapSheet,
    timeline,
    unavailable,
    visibleRows,
    waitingThreadMap,
    windowStart,
  } = stream;
  const row = props.row;
  const index = props.index;
  const message = row.message;
  // A soft summon is attached to the Bot's final Message. The attention list
  // owns whether it still waits; this session's handled map keeps the quiet
  // "Handled" mark after a silent dismissal until a reply restores the bubble.
  const [summonDismissing, setSummonDismissing] = createSignal(false);
  const [summonError, setSummonError] = createSignal<string | null>(null);
  const summon = () => {
    if (!isBot()) return undefined;
    return (chat.workspace.attentionSummons?.() ?? []).find((item) => item.message === message.id);
  };
  const summonHandled = () => chat.workspace.handledSummons?.()?.[message.id] === true;
  const replyAfter = () => {
    const rows = visibleRows();
    const position = rows.findIndex((candidate) => candidate.message.id === message.id);
    if (position < 0) return false;
    const thread = message.thread_id ?? (props.view.thread === message.id ? message.id : undefined);
    return rows.slice(position + 1).some((candidate) => {
      if (candidate.message.author.kind !== "user") return false;
      if (thread === undefined) return true;
      return (candidate.message.thread_id ?? candidate.message.id) === thread;
    });
  };
  const showSummon = () => summon() !== undefined && !summonHandled();
  const showHandled = () => summonHandled() && !replyAfter();
  async function dismissSummon() {
    const current = summon();
    if (current === undefined || summonDismissing()) return;
    setSummonDismissing(true);
    setSummonError(null);
    try {
      await chat.workspace.commands.command("summon_dismiss", { summon: current.summon });
      chat.workspace.onSummonDismissed?.(message.id);
      chat.workspace.onRefreshAttention?.();
    } catch (reason) {
      setSummonError(messageFor(reason));
    } finally {
      setSummonDismissing(false);
    }
  }
  const diagramLightbox = createDiagramLightbox();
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
  // A Group Thread shares the single Chat's jobline, not its row layout.
  const privateChat = () => !chat.team.group();

  function openTaskList(input: TaskListCardInput): Promise<string | null> | string | null {
    const groups = new Set(input.items.map((item) => item.group));
    if (groups.size === 1) {
      const group = [...groups][0];
      if (group) {
        if ((chat.workspace.groups() ?? []).some((known) => known.id === group)) {
          if (chat.actions.onOpenGroupBoard) return chat.actions.onOpenGroupBoard(group) ?? null;
          return (
            chat.actions.onOpenAction?.({
              kind: "group",
              group_id: group,
              open: "view",
            }) ?? null
          );
        }
        if ((chat.workspace.boards() ?? []).some((known) => known.board === group)) {
          return (
            chat.actions.onOpenAction?.({
              kind: "board",
              board_id: group,
              open: "view",
            }) ?? null
          );
        }
      }
    }
    chat.actions.onOpenAllTasks?.();
    return null;
  }
  const anchorsHeld = () => !groupStream() && heldAnchorId() === message.id;
  const createdBotsOf = (candidate: Message) =>
    candidate.author.kind === "bot" && chat.team.onCreatedBot
      ? (candidate.run_summary?.created_bots ?? []).filter(
          (result) => identity.botOf(result.bot) !== undefined,
        )
      : [];
  const createdBots = () => createdBotsOf(message);
  const isRoot = () => !message.thread_id || message.thread_id === message.id;
  // A Question Card carries the Message's own words, so the stream
  // draws the Card as that Message instead of repeating the text in a
  // bubble above it. A record that names no Question still draws its
  // placeholder, so it keeps the text bubble.
  const questionCard = () => message.card?.kind === "question" && Boolean(message.card?.question);
  // A Skill save Card carries the Message's whole content and its
  // record text stays empty; it draws no bubble above the Card.
  const skillSaveCard = () => message.card?.kind === SKILL_SAVE_CARD_KIND;
  const skillSave = () => skillSaveCards().get(message.id);
  const runActivity = createMemo(() =>
    message.run === null ? undefined : activityIndex().get(message.run),
  );
  const viewerIsAdmin = () =>
    chat.workspace.account().role === "owner" || chat.workspace.account().role === "admin";
  const failureTextIsKnown = (text: string) =>
    localizedFailureCopy(text, undefined, locale(), viewerIsAdmin()) !== null;
  // When a failed ActivityCard for this 1:1 Run sits directly below a
  // failure-only Bot Message (final row, no kept prose, files, cards, or
  // created Bots), avoid repeating the exact same failure sentence in a gray
  // bubble directly above it. Group chats keep the bubble because non-acting
  // observers do not see the card's error details and newer messages can
  // interleave.
  const failedActivityCarriesError = createMemo(() =>
    failedActivityCarriesErrorFor({
      group: chat.team.group(),
      message,
      activity: runActivity(),
      rowIndex: position(),
      rowCount: timeline.rows().length,
      failed: status.failed(),
      hasFilesOrCardOrCreatedBots:
        messageFiles(message).length > 0 || Boolean(message.card) || createdBots().length > 0,
      loc: locale(),
      viewerIsAdmin: viewerIsAdmin(),
    }),
  );
  const hasBubble = () =>
    !!message.text && !questionCard() && !skillSaveCard() && !failedActivityCarriesError();
  // A failure-only Bot Message deduplicated into its ActivityCard has text in
  // the record but no delivered bubble in this row.
  const bubbleVisible = () => !failedActivityCarriesError() && hasBubble();
  const workPlanOf = (group: string, thread: string, task?: string): WorkPlanSummary | null => {
    const store = chat.session.workPlans;
    if (store?.hasSurface(group, thread)) return store.summaryOf(group, thread);
    const tasks = props.view.tasks ?? [];
    const known = task
      ? tasks.find((entry) => entry.task === task)
      : tasks.find((entry) => entry.thread === thread || entry.root_message === thread);
    return known?.work_plan_summary ?? null;
  };
  const failureCode = createMemo(() => bubbleFailureCode(message, runActivity()));
  const bubbleReportsFailure = createMemo(() =>
    failureOnlyMessage(message, runActivity(), locale(), viewerIsAdmin()),
  );
  // Two transient failures in a row from the same Bot converge to one gentle
  // explanation and a quiet Retry instead of repeating the Continue prompt.
  const repeatedTransientFailure = createMemo(() => {
    if (!bubbleReportsFailure()) return false;
    return repeatedTransientFailureAt(
      message,
      runActivity(),
      timeline.rows(),
      position(),
      activityIndex(),
      locale(),
      viewerIsAdmin(),
    );
  });
  // A Bot Message that records a failure keeps its raw text in the record;
  // the bubble and copy action explain it in the reader's language. A
  // truncated reply keeps its generated prose as the Message, which reads as
  // prose and is never replaced.
  // The Run's activity is its own memo: a tool event that changes
  // another Run leaves this one the same value, so `shownText` does
  // not recompute (and neither do its failure checks).
  const shownText = createMemo(() => {
    if (!isBot() || message.run === null) return message.text;
    const activity = runActivity();
    if (activity && !activity.failed) return message.text;
    const activityFailure = activity?.failed && activity.error !== null ? activity.error : null;
    // A failed Run can keep the prose its Model generated before
    // the failure. Only a recognizable failure sentence is replaced, so
    // historical failure text never bypasses translation as kept prose.
    if (
      activityFailure !== null &&
      message.text !== activityFailure &&
      !failureTextIsKnown(message.text)
    ) {
      return message.text;
    }
    if (repeatedTransientFailure()) return t("chat.failure.repeated");
    const copy =
      (activityFailure !== null
        ? localizedFailureCopy(activityFailure, activity?.errorCode, locale(), viewerIsAdmin())
        : null) ?? localizedFailureCopy(message.text, undefined, locale(), viewerIsAdmin());
    return copy === null ? message.text : t(copy.key, copy.params);
  });
  // A transient fault or output cut offers one recovery action below the reply.
  const transientRetry = createMemo(() => {
    if (!isBot() || message.run === null) return null;
    const rows = timeline.rows();
    const group = chat.team.group();
    if (
      !bubbleTransientRetryEligible({
        message,
        activity: runActivity(),
        rows,
        rowIndex: position(),
        group,
        account: chat.workspace.account(),
        unavailable: unavailable(),
        submitting: chat.session.submitting(),
        busy: chat.session.busy(),
        retiring: chat.chrome.retiring() === true,
        retrying: retryingRun(),
        waiting:
          status.waitingForAnswer() ||
          status.questionWaiting() ||
          status.approvalWaiting() ||
          status.credentialWaiting() ||
          status.controlRequest() !== null ||
          status.queueLabel() !== null,
        anyActivityNotFailed: activities().some((entry) => !entry.failed),
        failedActivityCarriesError: failedActivityCarriesError(),
      })
    ) {
      return null;
    }
    const code = failureCode();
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
    const prev = previous();
    const canRetryPrev = canRetryPreviousUserMessage({
      message,
      previous: prev,
      accountId: chat.workspace.account().id,
      group: Boolean(group),
      thread: props.view.thread !== undefined,
    });
    if (repeatedTransientFailure()) {
      if (canRetryPrev && prev !== undefined) {
        return {
          mode: "retry" as const,
          label: t("chat.failure.retry"),
          text: prev.text,
          route: groupRoute(message.thread_id != null),
        };
      }
      const prompt = t("chat.activity.continuePrompt");
      const botName = identity.authorName(message);
      return {
        mode: "retry" as const,
        label: t("chat.failure.retry"),
        text: chat.team.group() ? `@${botName} ${prompt}` : prompt,
        route: groupRoute(true),
      };
    }
    if (code === "interrupted") {
      const prompt = t("chat.failure.interrupted.continuePrompt");
      const botName = identity.authorName(message);
      return {
        mode: "continue" as const,
        label: t("chat.failure.interrupted.continue"),
        text: chat.team.group() ? `@${botName} ${prompt}` : prompt,
        route: groupRoute(true),
      };
    }
    const hasPriorWork =
      (runActivity()?.actions.length ?? 0) > 0 || (message.run_summary?.action_count ?? 0) > 0;
    if (code === "truncated") {
      const prompt = t("chat.failure.continuePrompt");
      const botName = identity.authorName(message);
      return {
        mode: "continue" as const,
        label: t("chat.failure.continue"),
        text: chat.team.group() ? `@${botName} ${prompt}` : prompt,
        route: groupRoute(true),
      };
    }
    if (hasPriorWork) {
      const prompt = t("chat.activity.continuePrompt");
      const botName = identity.authorName(message);
      return {
        mode: "continue" as const,
        label: code === "empty_reply" ? t("chat.failure.retry") : t("chat.activity.continue"),
        text: chat.team.group() ? `@${botName} ${prompt}` : prompt,
        route: groupRoute(true),
      };
    }
    if (canRetryPrev && prev !== undefined) {
      return {
        mode: "retry" as const,
        label: t("chat.failure.retry"),
        text: prev.text,
        route: groupRoute(message.thread_id != null),
      };
    }
    const prompt = t("chat.activity.continuePrompt");
    const botName = identity.authorName(message);
    return {
      mode: "continue" as const,
      label: code === "empty_reply" ? t("chat.failure.retry") : t("chat.activity.continue"),
      text: chat.team.group() ? `@${botName} ${prompt}` : prompt,
      route: groupRoute(true),
    };
  });
  const summaryOf = (candidate: Message) => {
    const entry = candidate.run_summary;
    if (candidate.author.kind !== "bot" || !entry?.has_details || !chat.actions.onOpenRun) {
      return null;
    }
    return canReadRun(chat.session.messages(), chat.workspace.account().id, entry.run)
      ? entry
      : null;
  };
  const summary = () => summaryOf(message);
  const rootTaskOf = (candidate: Message) =>
    chat.team.group() && (!candidate.thread_id || candidate.thread_id === candidate.id)
      ? props.view.tasks?.find((task) => task.root_message === candidate.id)
      : undefined;
  const rootTask = createMemo(() => rootTaskOf(message));
  const isOwnUser = () =>
    message.author.kind === "user" && message.author.id === chat.workspace.account().id;
  // Only the User's own User Message from an external chat channel is
  // marked: a Bot reply and a native client Message carry no origin.
  const sourceChannel = () => (isOwnUser() && !isBot() ? message.source_channel : undefined);
  const sourceChannelLabel = () => {
    const channel = sourceChannel();
    if (!channel) return undefined;
    return channel === "weixin"
      ? t("chat.message.source.weixin")
      : t("chat.message.source.telegram");
  };
  const sourceChannelIcon = () =>
    sourceChannel() === "weixin" ? "channel-weixin" : "channel-telegram";
  const source = createMemo(() => {
    if (
      !privateChat() ||
      message.chat !== chat.session.conversationId() ||
      message.card ||
      !bubbleVisible() ||
      shownText() !== message.text
    ) {
      return false;
    }
    if (message.author.kind === "bot") return message.author.id === chat.team.chat()?.bot;
    return isOwnUser();
  });
  const quoted = createMemo(() =>
    privateChat() && isOwnUser() ? readChatQuote(message.text, message.reply_to) : null,
  );
  const screenContext = createMemo(() =>
    !isBot() && !quoted() ? parseScreenContextMessage(message.text) : null,
  );
  const [screenContextOpen, setScreenContextOpen] = createSignal(false);
  const author = () => identity.authorName(message);
  // One controller per Message owns its copy, read-aloud, Run, and
  // quote state; the hover controls and the bubble context menu both
  // read it, so a copy or a reading is never registered twice.
  let bubbleEl: HTMLDivElement | undefined;
  let articleEl: HTMLElement | undefined;
  const actions = createMessageActionsController(
    {
      get text() {
        if (isBot()) {
          return hasBubble()
            ? shownText()
            : cardVisible()
              ? cardPlainText(message.card)
              : undefined;
        }
        if (!hasBubble()) return undefined;
        const parsed = screenContext();
        return parsed && parsed.body !== "" ? parsed.body : message.text;
      },
      get onQuote() {
        const canQuote = source() || (privateChat() && isOwnUser() && bubbleVisible());
        return canQuote &&
          props.actions.onQuoteSelection &&
          !chat.session.submitting() &&
          !chat.chrome.retiring() &&
          !props.view.voiceActive
          ? () => {
              const text = isOwnUser()
                ? (screenContext()?.body ?? quoted()?.body ?? message.text).trim()
                : markdownToClipboard(message.text).plain.trim();
              props.actions.onQuoteSelection?.({ messageId: message.id, text });
            }
          : undefined;
      },
      get codeText() {
        return bubbleVisible() && bubbleEl ? messageCodeText(bubbleEl) : null;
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
      get playbackElement() {
        return () => articleEl ?? bubbleEl;
      },
      get onCopyReceipt() {
        return (kind: "copy" | "copyMarkdown" | "copyCode") => {
          dm.showReceipt(
            kind === "copyCode"
              ? t("chat.message.copiedCode")
              : kind === "copyMarkdown"
                ? t("chat.message.copiedMarkdown")
                : t("chat.message.copied"),
          );
        };
      },
    },
    {
      surface: untrack(() => (privateChat() ? "dm" : groupStream() ? "group" : "thread")),
    },
  );
  // Keep the current-position retry entry in step with this Message's
  // persistent copy failure. The row-end error and its alert remain the
  // single announcement.
  createEffect(
    () => ({
      state: privateChat() || groupStream() ? actions.copyState() : "idle",
      id: message.id,
    }),
    ({ state, id }, previous) => {
      if (state === previous?.state) return;
      if (state === "failed") {
        dm.showCopyFailure(id, actions.retryCopy);
      } else if (state === "working" || state === "copied") {
        // A new copy attempt or success on any Message takes over the
        // current-position slot; another row's inline failure stays
        // recoverable at its own row.
        dm.clearCopyFailure();
      } else {
        dm.clearCopyFailure(id);
      }
    },
  );
  onCleanup(() => dm.clearCopyFailure(untrack(() => message.id)));
  // The real control a Run dialog should return focus to for this row: the
  // bubble's own trigger when there is a bubble, otherwise the delivery
  // block's trigger or menu control rather than the tabindex=-1 article.
  const runReturnTrigger = (): HTMLElement | undefined => {
    if (bubbleEl) return messageMenuAnchor(bubbleEl);
    const article = articleEl;
    if (!article) return undefined;
    return (
      article.querySelector<HTMLElement>(".chat__message-trigger, .chat__bubble-sheet-trigger") ??
      article.querySelector<HTMLElement>(".chat__message-menu, .chat__copy, .chat__turn-copy") ??
      article
    );
  };
  const groupActionFacts = (): GroupActionFacts => ({
    author: author(),
    bot: isBot(),
    root: isRoot(),
    hasTask: rootTask() !== undefined,
    canPost: chat.team.group() ? canPostGroup(chat.team.group(), chat.workspace.account()) : false,
    hideReply: props.view.hideReply === true,
    reply: () => props.actions.onReply(message),
    promote: () => props.actions.onPromoteTask?.(message),
  });
  const bubbleMenuFacts = () => ({
    grouped: chat.team.group() != null,
    bot: isBot(),
    root: isRoot(),
    hasTask: rootTask() !== undefined,
    canPost: chat.team.group() ? canPostGroup(chat.team.group(), chat.workspace.account()) : false,
    canTrackFromChat: props.view.canTrackFromChat === true && !chat.team.group(),
    hideReply: props.view.hideReply === true,
    author: author(),
    reply: () => props.actions.onReply(message),
    promote: () => props.actions.onPromoteTask?.(message),
    runTrigger: runReturnTrigger,
  });
  const bubbleMenuItems = () => messageBubbleMenuItems(bubbleMenuFacts(), actions);
  const continuedMenuItems = () => messageBubbleMenuItems(bubbleMenuFacts(), actions, "menu");
  let bylineMenuTrigger: HTMLButtonElement | undefined;
  const bylineMenuOpen = () =>
    bubbleMenu()?.messageId === message.id && bubbleMenu()?.mode === "byline";
  const bylineMenuItems = () =>
    groupBylineMenuItems(groupActionFacts(), actions, groupNarrow(), () => bylineMenuTrigger);
  const bylineFacts: GroupBylineFacts = {
    get author() {
      return author();
    },
    get bot() {
      return isBot();
    },
    get root() {
      return isRoot();
    },
    get hasTask() {
      return rootTask() !== undefined;
    },
    get canPost() {
      return chat.team.group() ? canPostGroup(chat.team.group(), chat.workspace.account()) : false;
    },
    get hideReply() {
      return props.view.hideReply === true;
    },
    get reply() {
      return () => props.actions.onReply(message);
    },
    get promote() {
      return () => props.actions.onPromoteTask?.(message);
    },
    get narrow() {
      return groupNarrow();
    },
    get hasText() {
      return isBot() ? Boolean(actions.text()) : hasBubble();
    },
    get menuOpen() {
      return bylineMenuOpen();
    },
    get onOpenMenu() {
      return (trigger: HTMLButtonElement) => {
        if (bylineMenuOpen()) {
          setBubbleMenu(null);
          return;
        }
        setBubbleMenu({
          messageId: message.id,
          anchor: trigger,
          point: null,
          sheet: false,
          mode: "byline",
          narrow: groupNarrow(),
        });
      };
    },
    get onTrigger() {
      return (trigger: HTMLButtonElement | undefined) => {
        bylineMenuTrigger = trigger;
      };
    },
  };
  const dmTextRoot = () => bubbleEl?.querySelector<HTMLElement>(".chat__text") ?? null;
  const dmHasBody = () => bubbleVisible() && Boolean(dmTextRoot()?.textContent?.trim() ?? "");
  const fileNames = () =>
    messageFiles(message)
      .map((id) => chat.session.files()[id]?.name ?? "")
      .filter((name) => name !== "")
      .join(locale() === "zh-CN" ? "、" : ", ");
  const sheetBodyText = () => {
    if (isBot()) {
      return bubbleVisible()
        ? shownText()
        : cardVisible()
          ? (cardPlainText(message.card) ?? "")
          : "";
    }
    if (bubbleVisible()) {
      const parsed = screenContext();
      if (parsed && parsed.body !== "") return parsed.body;
      return quoted()?.body ?? message.text;
    }
    return cardVisible() ? (cardPlainText(message.card) ?? "") : "";
  };
  const sheetExcerpt = () =>
    messageExcerpt(sheetBodyText()) || messageExcerpt(fileNames()) || t("chat.attachments.label");
  let lastSheetParagraph: Element | null = null;
  const sheetQuick = () => actions.sheetQuickItems();
  const sheetMore = () => (isBot() ? actions.sheetMoreItems(runReturnTrigger) : []);
  const dmSheetAvailable = () => sheetQuick().length > 0 || sheetMore().length > 0 || dmHasBody();
  const groupSheetQuick = () => groupSheetQuickItems(groupActionFacts(), actions);
  const groupSheetMore = () =>
    groupSheetMoreItems(
      groupActionFacts(),
      actions,
      runReturnTrigger,
      messageCodeBlocks(dmTextRoot()),
    );
  const groupSheetAvailable = () =>
    groupSheetQuick().length > 0 || groupSheetMore().length > 0 || dmHasBody();
  const dmRowActionable = () => lastDeliveryBlock() !== null && dmSheetAvailable();
  // The last visible delivery block of this Message, in DOM order:
  // Card, standalone Files, created-Bot results, then its bubble.
  const standaloneFiles = () =>
    !bubbleVisible() && messageFiles(message).length > 0 && !docContinuation(message.id);
  const resolvedTaskStatus = () => {
    if (props.view.taskStatusOf) {
      const status = props.view.taskStatusOf(message);
      if (status !== undefined) return status;
    }
    return message.task_status ?? null;
  };
  const currentGroupId = () => chat.team.group()?.id ?? null;
  const currentThreadId = () => props.view.thread ?? props.view.activeThread ?? null;
  const cardVisible = () => Boolean(message.card) && resolvedTaskStatus()?.hidden !== true;
  const lastDeliveryBlock = (): "card" | "files" | "created" | "bubble" | null => {
    if (cardVisible()) return "card";
    if (standaloneFiles()) return "files";
    if (createdBots().length > 0) return "created";
    if (bubbleVisible()) return "bubble";
    return null;
  };
  const startSheetSelection = () => {
    const article = articleEl ?? bubbleEl?.closest<HTMLElement>("article[data-message]") ?? null;
    const textRoot = dmTextRoot();
    if (!article || !textRoot) return;
    const paragraph = lastSheetParagraph;
    lastSheetParagraph = null;
    // Entering selection takes over the current-position slot from an earlier
    // Message's copy failure; that row keeps its own inline error and Retry,
    // and the old entry never returns.
    dm.clearCopyFailure();
    dm.selection.begin({
      messageId: message.id,
      root: article,
      textRoot,
      paragraph,
      restoreFocus: () => (bubbleEl ? messageMenuAnchor(bubbleEl) : (articleEl ?? undefined)),
    });
  };
  const dmSheetModel = (): MessageSheetModel => ({
    author: isOwnUser() ? t("chat.message.selfAuthor") : author(),
    avatar: isBot() ? (
      <BotAvatar name={author()} picture={identity.botOf(message.author.id)?.picture} size="sm" />
    ) : (
      <Avatar name={author()} />
    ),
    time: timeOfDay(message.at),
    timeAt: message.at,
    excerpt: sheetExcerpt(),
    quick: sheetQuick(),
    selectText: dmHasBody() ? startSheetSelection : undefined,
    more: sheetMore(),
  });
  const groupSheetModel = (): MessageSheetModel => ({
    author: isOwnUser() ? t("chat.message.selfAuthor") : author(),
    avatar: isBot() ? (
      <BotAvatar name={author()} picture={identity.botOf(message.author.id)?.picture} size="sm" />
    ) : (
      <Avatar name={author()} />
    ),
    time: timeOfDay(message.at),
    timeAt: message.at,
    excerpt: sheetExcerpt(),
    quick: groupSheetQuick(),
    selectText: dmHasBody() ? startSheetSelection : undefined,
    more: groupSheetMore(),
  });
  const openBubbleMenu = (
    bubble: HTMLElement,
    point: { x: number; y: number } | null,
    sheet = false,
    paragraph: Element | null = null,
    options: { mode?: "context" | "byline" | "continued" | "sheet"; narrow?: boolean } = {},
  ): boolean => {
    if (sheet && privateChat()) {
      if (!dmSheetAvailable()) return false;
      lastSheetParagraph = paragraph;
      dm.cancelPicking();
      dm.dismissHint();
      dm.markOpenedSheet();
    } else if (sheet && groupStream()) {
      if (!groupSheetAvailable()) return false;
      lastSheetParagraph = paragraph;
      dm.cancelPicking();
      dm.dismissHint();
      dm.markOpenedSheet();
    } else if (sheet && threadTapSheet()) {
      if (!bubbleMenuable() || bubbleMenuItems().length < 1) return false;
      dm.cancelPicking();
      dm.dismissHint();
      dm.markOpenedSheet();
    } else {
      if (!bubbleMenuable()) return false;
      const minItems = sheet || options.mode === "continued" ? 1 : 2;
      if (bubbleMenuItems().length < minItems) return false;
    }
    setBubbleMenu({
      messageId: message.id,
      anchor: messageMenuAnchor(bubble),
      point,
      sheet,
      mode: options.mode ?? (sheet ? "sheet" : "context"),
      narrow: options.narrow === true,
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
    if (event.defaultPrevented) return;
    if (threadTapSheet()) return;
    if (groupStream() && groupPhone()) return;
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
      !openBubbleMenu(
        event.currentTarget,
        {
          x: event.clientX,
          y: event.clientY,
        },
        false,
        null,
        { mode: continuation() ? "continued" : "context" },
      )
    ) {
      return;
    }
    event.preventDefault();
  };
  const onBubbleKeyDown = (event: KeyboardEvent & { currentTarget: HTMLDivElement }) => {
    if (!bubbleMenuable()) return;
    if (event.target !== event.currentTarget) return;
    if (!isContextMenuKey(event)) return;
    const sheet = threadTapSheet() || (groupStream() && groupPhone());
    if (
      !openBubbleMenu(event.currentTarget, null, sheet, null, {
        mode: sheet ? "sheet" : continuation() ? "continued" : "context",
      })
    ) {
      return;
    }
    event.preventDefault();
  };
  const onBubbleClick = (event: MouseEvent & { currentTarget: HTMLDivElement }) => {
    if (threadTapSheet()) {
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
      return;
    }
    if (groupStream()) {
      if (event.defaultPrevented) return;
      // A completed tap can reveal Copy even on an all-code Message. Do not
      // capture pointerdown, selection or horizontal scrolling inside code.
      const target = event.target instanceof Element ? event.target : null;
      const code = target?.closest(".md-code");
      if (code && !target?.closest("button")) {
        if (groupTouch() && !window.getSelection()?.toString() && !dm.selection.active()) {
          code.querySelector("pre")?.focus({ preventScroll: true });
        }
        return;
      }
      if (!dm.picking()) return;
      if (shouldYieldLongPress(event, event.currentTarget)) return;
      if (!openBubbleMenu(event.currentTarget, null, true, null, { mode: "sheet" })) return;
      return;
    }
    if (!privateChat() || !dm.picking()) return;
    if (event.defaultPrevented) return;
    if (shouldYieldLongPress(event, event.currentTarget)) return;
    if (!openBubbleMenu(event.currentTarget, null, true)) return;
  };
  const handoffSource = () =>
    message.handoff
      ? identity.botNameOf(
          message.handoff.path[message.handoff.path.length - 2] ?? message.author.id,
        )
      : "";
  const handoffTarget = () =>
    message.handoff
      ? identity.botNameOf(message.handoff.path[message.handoff.path.length - 1] ?? "")
      : "";
  const handoffPath = () => message.handoff?.path.map(identity.botNameOf).join(" / ") ?? "";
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
  const hidden = () => chat.chrome.retiring() === true || timeline.retiringRow(row);
  const codingEntry = () => props.view.codingAction?.(message) ?? null;
  const dmDivider = createMemo(() =>
    privateChat() ? dmTimeDivider(previous(), message, locale()) : null,
  );
  const unreadHere = () => firstUnreadMessageId() === message.id;
  const groupDay = () => (
    <div class={`chat__day${unreadHere() ? " chat__day--with-unread" : ""}`}>
      <span class="chat__day-label">
        <Icon name="calendar" size="sm" class="chat__day-calendar" />
        {/* biome-ignore lint/a11y/useAriaPropsSupportedByRole: retain the full localized date behind Today and Yesterday. */}
        <time datetime={message.at} aria-label={dateTimeLabel(message.at, locale())}>
          {dmDayLabel(message.at, locale())}
        </time>
      </span>
    </div>
  );
  const rootFactsOf = (candidate: Message) => ({
    summary: summaries().get(candidate.id),
    unread: chat.session.unreadThreads()?.[candidate.id],
    draft: (chat.session.threadDrafts()?.[candidate.id] ?? "").trim() !== "",
    waiting: waitingThreadMap().get(candidate.id),
    liveCoding: props.view.codingThread?.(candidate.id) ?? null,
    waitingThreadIds: props.view.waitingThreadIds,
    rootTask: rootTaskOf(candidate),
    connectionUncertain: chat.session.connectionUncertain?.() === true,
  });
  // A desktop Group run of short plain replies shares one byline only while
  // nothing gives either turn its own identity: a card, attachment, failure,
  // quote, handoff, automation, channel origin, unread edge, topic entry,
  // activity, soft summon, or loaded-window edge all reopen the run.
  const groupBoundaryOf = (candidate: Message): boolean => {
    if (candidate.card || messageFiles(candidate).length > 0) return true;
    if (
      candidate.handoff != null ||
      candidate.automation != null ||
      candidate.source_channel != null
    ) {
      return true;
    }
    if (candidate.reply_to != null) return true;
    if (candidate.thread_id && candidate.thread_id !== candidate.id) return true;
    if (
      candidate.author.kind === "bot" &&
      ((chat.workspace.attentionSummons?.() ?? []).some((item) => item.message === candidate.id) ||
        chat.workspace.handledSummons?.()?.[candidate.id] === true)
    ) {
      return true;
    }
    if (candidate.author.kind !== "bot" && parseScreenContextMessage(candidate.text) !== null) {
      return true;
    }
    if (
      failureOnlyMessage(
        candidate,
        candidate.run === null ? undefined : activityIndex().get(candidate.run),
        locale(),
        viewerIsAdmin(),
      )
    ) {
      return true;
    }
    if (createdBotsOf(candidate).length > 0 || summaryOf(candidate) !== null) return true;
    if (props.view.activeThread === candidate.id) return true;
    // Every root can have an idle, zero-reply summary. Only a visible topic
    // row breaks a run. A draft, unread reply or Task still owns its root
    // while the list is loading, before a topic row can be drawn.
    const facts = rootFactsOf(candidate);
    return (
      groupThreadRootState(facts, candidate.id).showRow ||
      facts.draft ||
      facts.unread !== undefined ||
      facts.rootTask !== undefined
    );
  };
  const continuation = createMemo(() => {
    if (!groupStream() || compactActions()) return false;
    const before = previous();
    if (!before) return false;
    const beforePosition = rowPositions().get(before.id);
    const currentPosition = position();
    const adjacent =
      beforePosition !== undefined &&
      currentPosition >= 0 &&
      currentPosition - beforePosition === 1;
    // Compaction follows its message. A retry can only belong to the latest
    // reply by this Bot, so never to the predecessor in a same-author pair.
    if (
      before.compacted ||
      unreadHere() ||
      transientRetry() !== null ||
      cardsBefore(currentPosition).length > 0 ||
      (anchoredHeld() !== null && anchorsHeld())
    )
      return false;
    const detached = chat.session.detachedMessageIds() ?? [];
    return canGroupContinue(before, message, {
      beforeBoundary: groupBoundaryOf(before),
      currentBoundary: groupBoundaryOf(message),
      adjacent,
      windowStart: windowStart(message.id),
      detached: detached.includes(before.id) || detached.includes(message.id),
    });
  });
  createEffect(
    () =>
      groupStream()
        ? {
            continued: continuation(),
            topic: groupThreadRootState(rootFactsOf(message), message.id).showRow,
            compact: compactActions(),
          }
        : null,
    (layout, previous) => {
      if (!layout || !previous) return;
      if (
        layout.compact === previous.compact &&
        (layout.continued !== previous.continued || layout.topic !== previous.topic)
      ) {
        stream.preserveGroupAnchor(row.id);
      }
      if (layout.continued === previous.continued) return;
      const menu = untrack(bubbleMenu);
      if (menu?.messageId !== row.id || menu.sheet) return;
      // Switching between a continuation and its byline unmounts the menu's
      // original button. Close the portal and return to a real action on this
      // same row, not the old run.
      setBubbleMenu(null);
      queueMicrotask(() => {
        if (!articleEl?.isConnected || bubbleMenu() !== null) return;
        const target = articleEl.querySelector<HTMLElement>(
          ".chat__continued-menu, .chat__turn-actions button:not(:disabled), .chat__message-trigger",
        );
        (target ?? articleEl).focus({ preventScroll: true });
      });
    },
  );
  const triggerLabel = () => {
    const time = timeOfDay(message.at);
    const excerpt = sheetExcerpt();
    return time
      ? t("chat.message.triggerLabel", {
          author: isOwnUser() ? t("chat.message.selfAuthor") : author(),
          time,
          excerpt,
        })
      : t("chat.message.triggerLabelNoTime", {
          author: isOwnUser() ? t("chat.message.selfAuthor") : author(),
          excerpt,
        });
  };
  // Card rows need more space than consecutive text bubbles.
  const rowClass = () => {
    const parts = ["chat-row", isBot() || !isOwnUser() ? "chat-row--bot" : "chat-row--user"];
    if (cardVisible() || messageFiles(message).length > 0 || rootTask() || createdBots().length)
      parts.push("chat-row--card");
    if (chat.team.group() && startsRun()) parts.push("chat-row--author-change");
    if (chat.team.group() && summaries().has(message.id)) parts.push("chat-row--root");
    if (chat.team.group() && props.view.activeThread === message.id)
      parts.push("chat-row--thread-active");
    if (docContinuation(message.id)) parts.push("chat-row--doc-continuation");
    if (privateChat() && (dmDivider() !== null || unreadHere())) {
      parts.push("chat-row--after-divider");
    }
    if (groupStream() && unreadHere()) parts.push("chat-row--after-divider");
    if (continuation()) parts.push("chat-row--continued");
    if (privateChat() && lastDeliveryBlock() === null && dmDivider() === null && !unreadHere()) {
      parts.push("chat-row--empty");
    }
    if (hidden()) parts.push("chat-row--closing");
    return parts.join(" ");
  };
  const groupHold = () =>
    groupStream() &&
    (actions.copyState() === "copied" ||
      actions.copyState() === "failed" ||
      actions.speechStatus() === "loading" ||
      actions.speechStatus() === "playing" ||
      actions.speechStatus() === "failed" ||
      bubbleMenu()?.messageId === message.id);
  const bylineHasActions = () => {
    if (!groupStream() || compactActions() || continuation()) return false;
    const facts = groupActionFacts();
    const narrow = groupNarrow();
    const items = groupBylineMenuItems(facts, actions, narrow, () => undefined);
    const hasText = isBot() ? Boolean(actions.text()) : hasBubble();
    if (narrow) return !facts.hideReply || items.length > 0;
    if (facts.bot) {
      return !facts.hideReply || hasText || actions.speechVisible() || items.length > 0;
    }
    return (
      !facts.hideReply ||
      (facts.root && !facts.hasTask && facts.canPost) ||
      hasText ||
      items.length > 0
    );
  };
  const menuMode = () => {
    const current = bubbleMenu();
    return current?.messageId === message.id ? (current.mode ?? "context") : "context";
  };
  const menuItemsForRow = () => {
    if (!groupStream()) return bubbleMenuItems();
    if (menuMode() === "byline") return bylineMenuItems();
    if (menuMode() === "continued") return continuedMenuItems();
    return bubbleMenuItems();
  };
  const activeSheetModel = () => {
    if (bubbleMenu()?.messageId !== message.id || bubbleMenu()?.sheet !== true) return undefined;
    if (privateChat()) return dmSheetModel();
    if (groupStream()) return groupSheetModel();
    return undefined;
  };
  const menuContextForRow = () => {
    if (!groupStream() || bubbleMenu()?.sheet === true) return undefined;
    if (!continuation() && menuMode() !== "continued") return undefined;
    return {
      author: isOwnUser() ? t("chat.message.selfAuthor") : author(),
      time: timeOfDay(message.at),
      timeAt: message.at,
    };
  };
  const currentMenuAnchor = (): HTMLElement | undefined => {
    const current = bubbleMenu();
    if (current?.messageId !== message.id) return undefined;
    // A touch Sheet stays mounted across a split. Resolve its return target
    // when the panel asks for it, not by replacing the open menu and its items.
    if (current.sheet && !current.anchor.isConnected && articleEl?.isConnected) {
      return messageMenuAnchor(articleEl);
    }
    return current.anchor;
  };
  return (
    <>
      <For each={cardsBefore(position())}>
        {(item) => (
          <MessageCardSlot
            item={item}
            identity={identity}
            status={status}
            threadSourceFor={props.stream.threadSourceFor}
            onOpenCredential={(request, trigger) => {
              props.stream.setCredentialTrigger(trigger);
              setOpenCredentialId(request.request);
            }}
          />
        )}
      </For>
      <Show when={!privateChat() && unreadHere()}>
        <Show when={groupStream() && newDay()}>{groupDay()}</Show>
        <div class="chat__unread-divider" role="note" data-unread-divider="true">
          <span>{t("chat.unread.divider")}</span>
        </div>
      </Show>
      <Show when={privateChat() && anchorsHeld() && (dmDivider() !== null || unreadHere())}>
        <div
          class={`chat-row chat-row--divider${previous() === undefined ? " chat-row--first" : ""}`}
        >
          <div class={`chat__divider${previous() === undefined ? " chat__divider--first" : ""}`}>
            <Show when={dmDivider()}>
              {(divider) => (
                <div class={divider().kind === "day" ? "chat__day" : "chat__time"}>
                  {/* biome-ignore lint/a11y/useAriaPropsSupportedByRole: the date divider keeps its full localized day and time as the accessible name beside the visible shortened label. */}
                  <time datetime={message.at} aria-label={dateTimeLabel(message.at, locale())}>
                    <Show when={divider().date}>
                      {(date) => (
                        <>
                          <span class="chat__day-date">{date()}</span>{" "}
                        </>
                      )}
                    </Show>
                    <span class="chat__day-time">{divider().time}</span>
                  </time>
                </div>
              )}
            </Show>
            <Show when={unreadHere()}>
              <div class="chat__unread-divider" role="note" data-unread-divider="true">
                <span>{t("chat.message.unreadDivider")}</span>
              </div>
            </Show>
          </div>
        </div>
      </Show>
      <Show when={!groupStream() && anchorsHeld() ? anchoredHeld() : null}>
        {(held) => activityRow(held)}
      </Show>
      <div class={rowClass()} aria-hidden={hidden() ? "true" : undefined}>
        <Show when={privateChat()}>
          <Show when={!anchorsHeld() && (dmDivider() !== null || unreadHere())}>
            <div class={`chat__divider${previous() === undefined ? " chat__divider--first" : ""}`}>
              <Show when={dmDivider()}>
                {(divider) => (
                  <div class={divider().kind === "day" ? "chat__day" : "chat__time"}>
                    {/* biome-ignore lint/a11y/useAriaPropsSupportedByRole: the date divider keeps its full localized day and time as the accessible name beside the visible shortened label. */}
                    <time datetime={message.at} aria-label={dateTimeLabel(message.at, locale())}>
                      <Show when={divider().date}>
                        {(date) => (
                          <>
                            <span class="chat__day-date">{date()}</span>{" "}
                          </>
                        )}
                      </Show>
                      <span class="chat__day-time">{divider().time}</span>
                    </time>
                  </div>
                )}
              </Show>
              <Show when={unreadHere() && !anchorsHeld()}>
                <div class="chat__unread-divider" role="note" data-unread-divider="true">
                  <span>{t("chat.message.unreadDivider")}</span>
                </div>
              </Show>
            </div>
          </Show>
        </Show>
        <Show when={groupStream() && newDay() && !unreadHere()}>{groupDay()}</Show>
        <Show when={!privateChat() && !groupStream()}>
          <Show when={newDay()}>
            <div class="chat__day">
              <time datetime={message.at}>
                <Show when={previous() || !isToday(new Date(message.at))}>
                  {dayLabel(message.at, locale())}
                  {" · "}
                </Show>
                {timeOfDay(message.at)}
              </time>
            </div>
          </Show>
          <Show when={!newDay() && newGroup()}>
            <div class="chat__time">
              <time datetime={message.at}>{timeOfDay(message.at)}</time>
            </div>
          </Show>
        </Show>
        <article
          class={`chat__turn ${isBot() || !isOwnUser() ? "chat__turn--bot" : "chat__turn--user"}${
            groupTouch() ? " chat__turn--touch" : ""
          }${continuation() ? " chat__turn--continued" : ""}`}
          data-message={message.id}
          data-run-reply={
            message.author.kind === "bot"
              ? (message.run ?? message.run_summary?.run ?? undefined)
              : undefined
          }
          data-hold={groupHold() ? "true" : undefined}
          data-wait-card={showSummon() ? `summon:${summon()?.summon}` : undefined}
          tabindex={-1}
          ref={(element) => {
            articleEl = element;
            articleSheetOpeners.set(element, (paragraph) =>
              openBubbleMenu(bubbleEl ?? element, null, true, paragraph),
            );
          }}
        >
          <span class="sr-only">{author()}</span>
          <Show
            when={
              groupStream() && !groupPhone() && !continuation() ? groupAvatar(message.author) : null
            }
          >
            {(avatar) => (
              <span class="chat__author-avatar" aria-hidden="true">
                <GroupAvatarFace avatar={avatar()} />
              </span>
            )}
          </Show>
          <Show when={chat.team.group()}>
            <Show
              when={groupStream()}
              fallback={
                <div class="chat__author-line">
                  <Show
                    when={
                      isBot() && !(props.view.thread !== undefined && chat.chrome.mobile() === true)
                    }
                  >
                    <BotAvatar
                      name={author()}
                      picture={identity.botOf(message.author.id)?.picture}
                      size="sm"
                    />
                  </Show>
                  <Show
                    when={
                      props.view.thread !== undefined &&
                      chat.chrome.mobile() === true &&
                      !isOwnUser()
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
                  <Show when={props.view.thread !== undefined && chat.chrome.mobile() === true}>
                    <time class="chat__author-time" datetime={message.at}>
                      {timeOfDay(message.at)}
                    </time>
                  </Show>
                  <div
                    class="chat__turn-actions"
                    ref={(element) => {
                      if (!isBot() && hasBubble()) actions.setRoot(element);
                    }}
                  >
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
              }
            >
              <Show when={!continuation()}>
                <div class={`chat__author-line${isOwnUser() ? " chat__author-line--own" : ""}`}>
                  <Show when={groupPhone() && !isOwnUser() ? groupAvatar(message.author) : null}>
                    {(avatar) => (
                      <span class="chat__author-line-avatar" aria-hidden="true">
                        <GroupAvatarFace avatar={avatar()} />
                      </span>
                    )}
                  </Show>
                  <span class="chat__author" aria-hidden="true">
                    {author()}
                  </span>
                  <Show when={!groupPhone()}>
                    <time class="chat__author-time" datetime={message.at}>
                      {timeOfDay(message.at)}
                    </time>
                  </Show>
                  <Show when={!groupPhone() && !compactActions() && bylineHasActions()}>
                    <div
                      class="chat__turn-actions"
                      ref={(element) => actions.setRoot(element)}
                      data-state={actions.copyState()}
                      data-speech-state={actions.speechStatus()}
                      data-narrow={groupNarrow() ? "true" : undefined}
                    >
                      <GroupBylineActions
                        controller={actions}
                        facts={bylineFacts}
                        items={bylineMenuItems()}
                      />
                    </div>
                  </Show>
                </div>
              </Show>
            </Show>
          </Show>
          <Show when={continuation()}>
            <GroupContinuedActions
              controller={actions}
              label={t("chat.message.continuedActions", {
                author: isOwnUser() ? t("chat.message.selfAuthor") : author(),
                time: timeOfDay(message.at),
              })}
              open={bubbleMenu()?.messageId === message.id && bubbleMenu()?.mode === "continued"}
              onOpen={(trigger) => {
                if (bubbleMenu()?.messageId === message.id && bubbleMenu()?.mode === "continued") {
                  setBubbleMenu(null);
                  return;
                }
                openBubbleMenu(bubbleEl ?? trigger, null, false, null, { mode: "continued" });
              }}
            />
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
                <Show when={!groupStream() || handoff().path.length > 2}>
                  <span class="chat__handoff-path">
                    {t("group.handoff.chain", { path: handoffPath() })}
                  </span>
                </Show>
              </span>
            )}
          </Show>
          <Show
            when={
              privateChat()
                ? compactActions() && dmRowActionable()
                : groupStream() && groupTouch() && groupSheetAvailable()
            }
          >
            <button
              type="button"
              class="chat__message-trigger"
              aria-label={triggerLabel()}
              aria-haspopup="menu"
              aria-expanded={bubbleMenu()?.messageId === message.id ? "true" : "false"}
              onClick={(event) => {
                if (bubbleMenu()?.messageId === message.id) {
                  setBubbleMenu(null);
                  return;
                }
                openBubbleMenu(event.currentTarget, null, true);
              }}
            />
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
              when={
                privateChat() || groupStream()
                  ? bubbleVisible()
                  : !failedActivityCarriesError() &&
                    (hasBubble() ||
                      summary() ||
                      (isBot() && cardVisible() && Boolean(cardPlainText(message.card))))
              }
            >
              <div
                class={
                  privateChat() && isBot() && !cardVisible()
                    ? lastDeliveryBlock() === "bubble"
                      ? "chat__last-block"
                      : "chat__bubble-row"
                    : `chat__bubble-row${hasBubble() ? "" : " chat__bubble-row--card-only"}`
                }
                data-dm-last-block={
                  privateChat() && isBot() && !cardVisible() && lastDeliveryBlock() === "bubble"
                    ? "bubble"
                    : undefined
                }
              >
                <Show when={!chat.team.group() && !isBot() && hasBubble() && !compactActions()}>
                  <div
                    class="chat__user-actions"
                    data-state={actions.copyState()}
                    ref={(element) => actions.setRoot(element)}
                  >
                    <TimelineTooltipButton
                      class="chat__copy"
                      label={actions.copyLabel()}
                      onClick={actions.copy}
                    >
                      <Icon name={actions.copyIcon()} size="sm" />
                    </TimelineTooltipButton>
                    <span class="sr-only" role="status" aria-live="polite">
                      {actions.copyState() === "copied"
                        ? (actions.copyFeedback()?.label ?? "")
                        : ""}
                    </span>
                  </div>
                </Show>
                <Show when={hasBubble() && sourceChannel()}>
                  <Tooltip
                    content={sourceChannelLabel() ?? ""}
                    describe={false}
                    class="chat__source-channel-anchor"
                  >
                    <span class="chat__source-channel" role="img" aria-label={sourceChannelLabel()}>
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
                    class={`chat__bubble ${
                      isBot() || !isOwnUser() ? "chat__bubble--bot" : "chat__bubble--user"
                    }${showSummon() ? " chat__bubble--summon" : ""}`}
                    data-quote-source={source() ? message.id : undefined}
                    tabindex={bubbleMenuable() ? -1 : undefined}
                    onContextMenu={onBubbleContextMenu}
                    onKeyDown={onBubbleKeyDown}
                    onClick={onBubbleClick}
                  >
                    <Show when={showSummon()}>
                      <span class="chat__summon-bar" data-summon-bar="true" aria-hidden="true" />
                      <div class="chat__summon-head" data-summon-head="true">
                        <span class="chat__summon-label">{summonActionLabel(summon()?.kind)}</span>
                        <button
                          type="button"
                          class="chat__summon-dismiss"
                          aria-label={
                            groupPhone()
                              ? t("attention.summon.gotIt")
                              : t("attention.summon.markHandled")
                          }
                          disabled={summonDismissing()}
                          data-summon-dismiss={summon()?.summon}
                          onClick={(event) => {
                            event.stopPropagation();
                            void dismissSummon();
                          }}
                        >
                          <Show when={groupPhone()} fallback={<Icon name="check" size="sm" />}>
                            <span>{t("attention.summon.gotIt")}</span>
                          </Show>
                        </button>
                      </div>
                    </Show>
                    <Show when={showSummon() ? summonError() : null}>
                      {(messageText) => (
                        <p class="chat__summon-error" role="alert">
                          {messageText()}
                        </p>
                      )}
                    </Show>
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
                          onClick={() => void timeline.locateQuote(entry().quote)}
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
                                name={screenContextOpen() ? "chevron-down" : "chevron-right"}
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
                              when={chat.team.group() != null}
                              fallback={
                                <InlineEntityText
                                  text={screenContext()?.body ?? quoted()?.body ?? message.text}
                                />
                              }
                            >
                              <GroupMentionText
                                text={screenContext()?.body ?? message.text}
                                bots={groupMentionBots(message)}
                                users={groupMentionUsers(message)}
                                allBots={message.all_bots === true}
                                linkify
                              />
                            </Show>
                          </p>
                        </Show>
                      }
                    >
                      <Show
                        when={bubbleReportsFailure()}
                        fallback={
                          <Markdown text={shownText()} onExpandDiagram={diagramLightbox.open} />
                        }
                      >
                        <div role="alert">
                          <Markdown text={shownText()} onExpandDiagram={diagramLightbox.open} />
                        </div>
                      </Show>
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
                    <Show when={showHandled()}>
                      <span class="chat__summon-handled" data-summon-handled="true">
                        <Icon name="check" size="sm" />
                        <span>{t("attention.summon.handled")}</span>
                      </span>
                    </Show>
                  </div>
                </Show>
                <Show when={isBot()}>
                  <Show when={privateChat()}>
                    <Show
                      when={!cardVisible() && !compactActions() && lastDeliveryBlock() === "bubble"}
                    >
                      <MessageActions
                        controller={actions}
                        variant="dm"
                        narrow={dmNarrow()}
                        showStatus={false}
                        sheetOpen={
                          bubbleMenu()?.messageId === message.id && bubbleMenu()?.sheet === true
                        }
                      />
                    </Show>
                  </Show>
                  <Show when={!privateChat() && props.view.thread !== undefined}>
                    <MessageActions
                      controller={actions}
                      variant="group"
                      compact={compactActions()}
                    />
                  </Show>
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
              {(result, index) => (
                <Show when={identity.botOf(result.bot)}>
                  {(bot) => {
                    const card = () => (
                      <CreatedBotCard
                        bot={bot()}
                        instructionsFailed={result.instructions_failed && !bot().instructions}
                        onOpen={(destination) => chat.team.onCreatedBot?.(bot(), destination)}
                      />
                    );
                    return (
                      <Show
                        when={
                          privateChat() &&
                          lastDeliveryBlock() === "created" &&
                          index() === createdBots().length - 1 &&
                          !compactActions() &&
                          actions.hasDesktopActions(dmNarrow())
                        }
                        fallback={card()}
                      >
                        <div class="chat__last-block" data-dm-last-block="created">
                          {card()}
                          <Show when={isBot() && !compactActions()}>
                            <MessageActions
                              controller={actions}
                              variant="dm"
                              narrow={dmNarrow()}
                              showStatus={false}
                              sheetOpen={
                                bubbleMenu()?.messageId === message.id &&
                                bubbleMenu()?.sheet === true
                              }
                            />
                          </Show>
                        </div>
                      </Show>
                    );
                  }}
                </Show>
              )}
            </For>
            <Show when={!hasBubble() && messageFiles(message).length > 0}>
              {(() => {
                const files = (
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
                );
                return (
                  <Show
                    when={
                      privateChat() &&
                      isBot() &&
                      lastDeliveryBlock() === "files" &&
                      !compactActions() &&
                      actions.hasDesktopActions(dmNarrow())
                    }
                    fallback={files}
                  >
                    <div
                      class="chat__last-block chat__last-block--files"
                      data-dm-last-block="files"
                    >
                      {files}
                      <Show when={!compactActions()}>
                        <MessageActions
                          controller={actions}
                          variant="dm"
                          narrow={dmNarrow()}
                          showStatus={false}
                          sheetOpen={
                            bubbleMenu()?.messageId === message.id && bubbleMenu()?.sheet === true
                          }
                        />
                      </Show>
                    </div>
                  </Show>
                );
              })()}
            </Show>
            {/* A Message shows its Card beside its text; neither is
                        nested in the other. A Question Card is the exception:
                        it renders the Message's own words, so no bubble
                        repeats them. */}
            <Show when={cardVisible() ? message.card : undefined}>
              {(card) => (
                <div
                  class={
                    privateChat() ? "chat__last-block chat__last-block--card" : "chat__card-host"
                  }
                  data-dm-last-block={privateChat() ? "card" : undefined}
                >
                  <Switch
                    fallback={
                      <MessageCardRenderer
                        card={card()}
                        messageId={message.id}
                        files={chat.session.files()}
                        groups={chat.workspace.groups()}
                        boards={chat.workspace.boards()}
                        onOpenTaskRef={chat.actions.onOpenTaskRef}
                        onOpenTaskList={openTaskList}
                        onOpenPage={props.actions.onOpenPage}
                        onOpenAction={chat.actions.onOpenAction}
                        peopleEvents={chat.workspace.peopleEvents()}
                        taskStatus={resolvedTaskStatus()}
                        messageAt={message.at}
                        currentChatBotId={chat.team.bot()?.id ?? null}
                        currentGroupId={currentGroupId()}
                        currentThreadId={currentThreadId()}
                        onOpenTaskDetail={chat.actions.onOpenTaskRef}
                        workPlanOf={workPlanOf}
                        canOpenWaitInPlace={props.view.canOpenWaitInPlace}
                        canPromote={canPostCard()}
                        onSend={canSendCard() ? (text) => sendFromCard(message, text) : undefined}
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
                        onClosed={() => timeline.removeRow(row)}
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
                    <Match when={card().kind === "question" ? (card().question ?? null) : null}>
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
                            actingName={identity.userNameOf(question().acting)}
                            pending={chat.session.decidingQuestion() === question().question}
                            closed={question().closed === true}
                            readOnly={unavailable()}
                            onDecide={chat.session.onDecideQuestion}
                          />
                        );
                      }}
                    </Match>
                  </Switch>
                  <Show when={privateChat() && isBot() && !compactActions()}>
                    <MessageActions
                      controller={actions}
                      variant="dm"
                      narrow={dmNarrow()}
                      showStatus={false}
                      sheetOpen={
                        bubbleMenu()?.messageId === message.id && bubbleMenu()?.sheet === true
                      }
                    />
                  </Show>
                </div>
              )}
            </Show>
            <Show when={privateChat() && (bubbleVisible() || cardVisible())}>
              <MessageActionStatus
                controller={actions}
                messageId={message.id}
                announce={isBot() || compactActions()}
              />
            </Show>
          </div>
          <Show when={groupStream() && (bubbleVisible() || Boolean(message.card) || isBot())}>
            <MessageActionStatus controller={actions} messageId={message.id} />
          </Show>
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
            when={(!chat.team.group() || props.view.thread !== undefined) && codingEntry() !== null}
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
                      {[action().toolLabel, action().duration].filter((part) => part).join(" · ")}
                      <Icon name="chevron-right" size="sm" />
                    </span>
                  </button>
                )}
              </Show>
            </Show>
          </Show>
          <Show when={chat.team.group() && props.view.thread === undefined}>
            <GroupThreadRootBar
              message={message}
              {...rootFactsOf(message)}
              phone={groupPhone()}
              groupAvatar={groupAvatar}
              replyLabel={replyLabel}
              onOpen={() => props.actions.onOpenThread?.(message.id)}
            />
          </Show>
          <Show when={threadTapSheet() && bubbleMenuable() && bubbleMenuItems().length > 0}>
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
        <Show when={bubbleMenuable() || privateChat()}>
          <MessageBubbleMenu
            messageId={message.id}
            sheet={bubbleMenu()?.messageId === message.id && bubbleMenu()?.sheet === true}
            open={bubbleMenu()?.messageId === message.id}
            anchor={currentMenuAnchor()}
            point={bubbleMenu()?.messageId === message.id ? (bubbleMenu()?.point ?? null) : null}
            items={menuItemsForRow()}
            sheetModel={activeSheetModel()}
            menuContext={menuContextForRow()}
            onClose={(reason) => {
              const current = bubbleMenu();
              const anchor = currentMenuAnchor();
              const wasSheet = current?.messageId === message.id && current.sheet === true;
              setBubbleMenu(null);
              if (wasSheet && reason === "outside" && anchor?.isConnected) {
                queueMicrotask(() => anchor.focus({ preventScroll: true }));
              }
            }}
          />
        </Show>
        {/* The boundary the Chat's compaction left. The stream
                    still shows every Message above it, and choosing the
                    mark opens the summary that stands in for that span. */}
        <Show when={message.compacted}>
          <CompactionMarker summary={message.compacted_summary ?? null} />
        </Show>
      </div>
      {diagramLightbox.host()}
    </>
  );
}
