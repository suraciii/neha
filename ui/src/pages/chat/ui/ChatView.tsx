import type { JSX } from "@solidjs/web";
import {
  createEffect,
  createMemo,
  createSignal,
  createTrackedEffect,
  Loading,
  lazy,
  onCleanup,
  onSettled,
  Show,
  untrack,
} from "solid-js";
import { runFailure } from "@/pages/chat/model/runs";
import type {
  AttentionEntry,
  BotPicture,
  Group,
  Message,
  TaskStatusEntryHydration,
  TaskStatusHydration,
  TaskView,
  ThreadSummary,
} from "@/shared/api";
import { locale, t } from "@/shared/i18n";
import { registerClientUpdateGuard } from "@/shared/lib/browser";
import {
  cardSummary,
  createFoldController,
  type WorkProgressState,
  workProgressEntryVisible,
  workProgressStateOf,
} from "@/shared/lib/chat";
import {
  botDisplayName,
  type CodingEntry,
  type CodingScope,
  createProcessList,
  hostedWorkerState,
  runningProcessCountsByThread,
} from "@/shared/lib/computers";
import {
  assignableBots,
  canManageGroup,
  canPostBoard,
  canPostGroup,
  groupThreadRunSignals,
  groupWaitingForMe,
  inferThreadTaskTitle,
  isLiveInfoNotRunning,
  noTaskFilter,
  planPlainGroupReady,
  resolveTaskLiveInfo,
  type TaskLiveInfo,
  taskBotOwner,
  taskFilterActive,
  taskPermissions,
  taskRequestEntries,
} from "@/shared/lib/domain";
import {
  failureLooksLikeQueueExhausted,
  localizedFailureCopy,
  messageFor,
} from "@/shared/lib/errors";
import { plainPreview } from "@/shared/lib/format";
import {
  createAudioPlaybackController,
  createMediaQuery,
  createNowTicker,
  createWorkspacePaneWidth,
} from "@/shared/lib/interaction";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import CreditSupportLink from "@/shared/ui/CreditSupportLink";
import Icon from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import SegmentedControl from "@/shared/ui/SegmentedControl";
import SplitResizer from "@/shared/ui/SplitResizer";
import { TooltipPopover, useTooltip } from "@/shared/ui/Tooltip";
import { WorkProgressDockBar, WorkProgressPanel } from "@/shared/ui/WorkProgress";
import type { VoiceSessionWaitKind } from "@/shared/voice";
import {
  parseTaskDetailCardInput,
  parseTaskListCardInput,
  TASK_DETAIL_CARD_KIND,
  TASK_LIST_CARD_KIND,
  TASK_REF_CARD_KIND,
  type TaskOpenWaitFocus,
  taskListCardHasEmptyItems,
  taskRefCardReference,
} from "@/widgets/answer-cards";
import { CodingSummaryBar } from "@/widgets/background-processes";
import { DeferredWakeBar } from "@/widgets/deferred-wake";
import PageViewer from "@/widgets/page-viewer";
import TaskFormSheet, { type TaskFormResult } from "@/widgets/task-form-sheet";
import { BoardTaskLanes } from "@/widgets/task-lanes";
import { attentionId } from "../model/attention";
import { isRequestClosed } from "../model/credentials";
import {
  type GroupMainView,
  type GroupView,
  showGroupViewSwitch,
  writeGroupViewPreference,
} from "../model/groupView";
import { createNextPromptController } from "../model/nextPrompt";
import { createNotificationMuteToggle } from "../model/notifications";
import { canReadRun } from "../model/runAccess";
import { threadForEntry } from "../model/threadWaiting";
import type { ModelPickerHandle } from "./BotModelPicker";
import ChatHeader from "./chat/ChatHeader";
import ChatOverlays from "./chat/ChatOverlays";
import ChatScreen from "./chat/ChatScreen";
import CodingOverlays from "./chat/CodingOverlays";
import Composer from "./chat/Composer";
import { codingDirectoryOptions, codingMessageAction, createCodingState } from "./chat/coding";
import { ChatViewProvider } from "./chat/context";
import DigestCard from "./chat/DigestCard";
import { createDmInteraction } from "./chat/dmInteraction";
import { groupViewItems } from "./chat/groupViewTabs";
import { createChatIdentity } from "./chat/identity";
import MessageTimeline, {
  type MessageTimelineActions,
  type MessageTimelineView,
} from "./chat/MessageTimeline";
import type { ChatViewProps } from "./chat/props";
import {
  copyFailureFocusTarget,
  inlineCopyFailureRetry,
  isInReadableViewport,
} from "./chat/readableViewport";
import { createChatStatus } from "./chat/status";
import TimelineReturns from "./chat/TimelineReturns";
import { useChatModelQuota } from "./chat/useChatModelQuota";
import { useChatOverlay } from "./chat/useChatOverlay";
import { createChromeDepth } from "./chat/useChromeDepth";
import {
  type ComposerContext,
  type ComposerContextAccepted,
  type ComposerContextField,
  type ComposerContextPublishOptions,
  type ComposerContextRevisions,
  type ComposerContextSlot,
  createComposer,
  type PendingAttachment,
  releasePendingAttachments,
} from "./chat/useComposer";
import { useGroupWorkspace } from "./chat/useGroupWorkspace";
import { useLocalComputerBanner } from "./chat/useLocalComputerBanner";
import { createMessageTimeline } from "./chat/useMessageTimeline";
import { createVermilionChatMotion } from "./chat/vermilionChatMotion";
import { WaitJumpButton, type WaitJumpSummary } from "./chat/WaitJump";
import { createWaitCardVisibility } from "./chat/waitVisibility";
import { exportConversation } from "./exportConversation";
import type { GroupAction } from "./GroupActionDialog";
import GroupBoardFilter from "./GroupBoardFilter";
import type { DirectoryFilter } from "./GroupThreads";
import UnlockHintBar from "./UnlockHintBar";
import "./ChatView.css";

const GroupCanvas = lazy(() => import("./GroupCanvas"));
const GroupThreads = lazy(() => import("./GroupThreads"));
const ThreadView = lazy(() => import("./ThreadView"));

// The most referenced Thread ids one directory read names at once; the
// workspace chunks each request to the server's per-call id bound.
const MAX_REFERENCED_THREAD_IDS = 2000;

export type { ChatViewProps } from "./chat/props";

// Keeps the billing phrase whole inside a wrapping quota sentence without
// hardcoding one language: the phrase is the existing action translation.
function quotaBannerText(text: string): string | JSX.Element[] {
  const phrase = t("chat.quotaBanner.openBilling");
  if (!phrase || !text.includes(phrase)) return text;
  const segments: JSX.Element[] = [];
  text.split(phrase).forEach((part, index) => {
    if (index > 0) segments.push(<span class="chat__quota-phrase">{phrase}</span>);
    if (part !== "") segments.push(part);
  });
  return segments;
}

function GroupFilterMount(props: {
  setMount: (element: HTMLElement | undefined) => void;
  clearMount: (element: HTMLElement) => void;
  head?: boolean;
}) {
  let element: HTMLDivElement | undefined;
  onCleanup(() => {
    const mounted = element;
    const clear = props.clearMount;
    if (mounted) queueMicrotask(() => clear(mounted));
  });
  return (
    <div
      class={props.head ? "chat__head-filter" : "chat__group-views-actions"}
      data-group-views-actions={props.head ? undefined : "true"}
      data-head-filter={props.head ? "true" : undefined}
      ref={(node) => {
        element = node;
        props.setMount(node);
      }}
    />
  );
}

// The Chat page's assembly root. Record state and drafts belong to ChatPage;
// the controllers below own the stream, composer, Group view, and shared status
// projection for one mounted view. This component only wires those capabilities
// together and holds the overlay state that more than one of them opens.
function ThreadPeekButton(props: { label: string; tooltip: string; onClick: () => void }) {
  const [anchor, setAnchor] = createSignal<HTMLButtonElement>();
  const tip = useTooltip({
    content: () => props.tooltip,
    anchor,
    describe: () => false,
    keyboardFocusOnly: true,
  });

  return (
    <>
      <button
        ref={setAnchor}
        class="chat__thread-peek"
        type="button"
        aria-label={props.label}
        onMouseEnter={tip.onMouseEnter}
        onMouseLeave={tip.onMouseLeave}
        onPointerDown={tip.onPointerDown}
        onFocus={tip.onFocusIn}
        onBlur={tip.onFocusOut}
        onClick={props.onClick}
      />
      <TooltipPopover
        anchor={anchor()}
        open={tip.open()}
        tooltipId={tip.tooltipId}
        content={props.tooltip}
        onClose={tip.hide}
      />
    </>
  );
}

// Place a transient receipt or the persistent copy-failure banner without
// changing layout. The bottom spot clears the composer and shares a 8px gap
// with the return row; when the last delivery block sits at the stream's foot
// the notice swaps to the top below the header so it never covers it.
function placeFloatingNotice(element: HTMLElement): void {
  const conversation = element.closest<HTMLElement>(".chat__conversation");
  if (conversation === null) return;
  const conversationRect = conversation.getBoundingClientRect();
  if (conversationRect.width === 0 || conversationRect.height === 0) return;
  if (element.getBoundingClientRect().height === 0) return;
  const gap = 8;
  const header = conversation.querySelector<HTMLElement>(".chat__head");
  const composer = conversation.querySelector<HTMLElement>(".composer");
  const returns = conversation.querySelector<HTMLElement>(".chat__returns, .dock > .chat__return");
  const stream = conversation.querySelector<HTMLElement>(".chat__stream");
  if (stream !== null) {
    const streamRect = stream.getBoundingClientRect();
    const articles = stream.querySelectorAll<HTMLElement>("article[data-message]");
    const last = articles[articles.length - 1];
    if (last !== undefined) {
      const blocks = [
        last,
        ...last.querySelectorAll<HTMLElement>(
          ".chat__bubble, .message-files, .created-bot, .chat__last-block > :not(.chat__answer-footer)",
        ),
      ];
      const lastBottom = Math.max(...blocks.map((node) => node.getBoundingClientRect().bottom));
      const paddingBottom = Number.parseFloat(getComputedStyle(stream).paddingBottom) || 0;
      const foot = streamRect.bottom - paddingBottom;
      if (lastBottom >= foot - 4 && lastBottom <= streamRect.bottom + 1) {
        const headerBottom = header?.getBoundingClientRect().bottom ?? conversationRect.top;
        element.style.bottom = "auto";
        element.style.top = `${Math.max(gap, headerBottom + gap - conversationRect.top)}px`;
        return;
      }
    }
  }
  const composerTop = composer?.getBoundingClientRect().top ?? conversationRect.bottom;
  let bottomY = composerTop - 16;
  const returnsRect = returns?.getBoundingClientRect();
  if (
    returns !== null &&
    returnsRect !== undefined &&
    returnsRect.height > 0 &&
    getComputedStyle(returns).display !== "none"
  ) {
    bottomY = Math.min(bottomY, returnsRect.top - gap);
  }
  element.style.top = "auto";
  element.style.bottom = `${Math.max(gap, conversationRect.bottom - bottomY)}px`;
}

export default function ChatView(props: ChatViewProps) {
  // The five ports as one stable object. Reading them once under untrack keeps
  // the props proxy out of the context and the pure projections; the accessors
  // inside each port stay live.
  const ports: ChatViewProps = untrack(() => ({
    session: props.session,
    workspace: props.workspace,
    team: props.team,
    actions: props.actions,
    chrome: props.chrome,
  }));

  const [membersOpen, setMembersOpen] = createSignal(false);
  const [groupAction, setGroupAction] = createSignal<GroupAction | null>(null);
  // The live voice conversation replaces the composer; the jobline and status
  // rows use this to stay quiet instead of repeating what the Dock says.
  const [voiceActive, setVoiceActive] = createSignal(false);
  const [voiceWaitKind, setVoiceWaitKind] = createSignal<VoiceSessionWaitKind | null>(null);
  // Whether the composer's end control currently owns Stop; the single-Chat
  // jobline then omits its own Stop so only one control offers it.
  const [composerStop, setComposerStop] = createSignal(false);
  const phoneLayout = createMediaQuery("(max-width: 560px)");
  const [conversationEl, setConversationEl] = createSignal<HTMLDivElement>();
  const [dockEl, setDockEl] = createSignal<HTMLDivElement>();
  const dmInteraction = createDmInteraction();
  let receiptEl: HTMLDivElement | undefined;
  let copyFailureEl: HTMLDivElement | undefined;
  let copyFailureSource: HTMLElement | null = null;
  const [inlineFailureVisibility, setInlineFailureVisibility] = createSignal<{
    messageId: string;
    visible: boolean;
  } | null>(null);
  const updateInlineFailureVisibility = () => {
    const failure = untrack(() => dmInteraction.copyFailure());
    if (failure === null) {
      setInlineFailureVisibility((current) => (current === null ? current : null));
      return;
    }
    const retry = inlineCopyFailureRetry(failure.messageId);
    const visible = isInReadableViewport(retry);
    if (visible) {
      const active = typeof document === "undefined" ? null : document.activeElement;
      if (active instanceof HTMLElement && active.closest(".chat__copy-failure-banner") !== null) {
        // The reader had focus in the floating entry while scrolling the
        // inline row into view; hand the keyboard to the now-visible Retry.
        queueMicrotask(() => {
          if (dmInteraction.copyFailure()?.messageId !== failure.messageId) return;
          const target = inlineCopyFailureRetry(failure.messageId);
          if (isInReadableViewport(target)) target?.focus({ preventScroll: true });
        });
      }
    }
    setInlineFailureVisibility((current) =>
      current?.messageId === failure.messageId && current.visible === visible
        ? current
        : { messageId: failure.messageId, visible },
    );
  };
  const activeCopyFailure = () => {
    const failure = dmInteraction.copyFailure();
    if (failure === null) return null;
    if (
      ports.team.group() &&
      (groupView() !== "stream" ||
        canvasOpen() ||
        (threadId() !== null && (compactThread() || threadWide())))
    ) {
      return null;
    }
    const visibility = inlineFailureVisibility();
    return visibility?.messageId === failure.messageId && visibility.visible ? null : failure;
  };
  const dismissCopyFailure = (messageId: string, keyboard: boolean) => {
    dmInteraction.dismissCopyFailure();
    // A touch dismissal leaves focus alone. Keyboard dismissal returns focus
    // to the inline Retry only when it is fully readable, otherwise to a
    // visible source control or the reading area itself, without scrolling or
    // opening the input method.
    if (!keyboard) return;
    copyFailureFocusTarget(messageId, copyFailureSource)?.focus({ preventScroll: true });
  };
  const positionNotices = () => {
    if (receiptEl?.isConnected) placeFloatingNotice(receiptEl);
    if (copyFailureEl?.isConnected) placeFloatingNotice(copyFailureEl);
    updateInlineFailureVisibility();
  };
  createEffect(
    () => ({
      receipt: dmInteraction.receipt(),
      selectionReceipt: dmInteraction.selection.receipt(),
      failure: dmInteraction.copyFailure(),
      failureEntry: activeCopyFailure() !== null,
    }),
    ({ receipt, selectionReceipt, failure, failureEntry }) => {
      positionNotices();
      if (!receipt && !selectionReceipt && !failure && !failureEntry) return;
      let frame = 0;
      const schedule = () => {
        if (typeof requestAnimationFrame !== "function") {
          positionNotices();
          return;
        }
        if (frame !== 0) return;
        frame = requestAnimationFrame(() => {
          frame = 0;
          positionNotices();
        });
      };
      schedule();
      document.addEventListener("scroll", schedule, true);
      window.addEventListener("resize", schedule);
      window.visualViewport?.addEventListener("resize", schedule);
      return () => {
        document.removeEventListener("scroll", schedule, true);
        window.removeEventListener("resize", schedule);
        window.visualViewport?.removeEventListener("resize", schedule);
        if (frame !== 0) cancelAnimationFrame(frame);
      };
    },
  );
  createEffect(
    () => dmInteraction.copyFailure(),
    (failure) => {
      if (failure === null) {
        copyFailureSource = null;
        return;
      }
      const active = typeof document === "undefined" ? null : document.activeElement;
      copyFailureSource =
        active instanceof HTMLElement &&
        active !== document.body &&
        active.closest(".chat__conversation") !== null
          ? active
          : null;
    },
  );
  createEffect(
    () => dmInteraction.selection.receipt(),
    (receipt) => {
      // A selection copy success shows its own receipt in the same slot and
      // takes over from an earlier Message's current-position failure entry.
      if (receipt !== "") dmInteraction.clearCopyFailure();
    },
  );
  const [groupView, setGroupView] = createSignal<GroupMainView>("stream");
  // The Threads directory's active filter, mirrored from GroupThreads so the
  // "mine" filter can read the whole Group's participated Threads on demand.
  const [threadDirectoryFilter, setThreadDirectoryFilter] = createSignal<DirectoryFilter>("all");
  createEffect(
    () => [ports.team.group()?.id ?? null, groupView() === "threads"] as const,
    ([group, threads], previous) => {
      const groupChanged = previous !== undefined && previous[0] !== group;
      if (group === null || !threads || groupChanged) setThreadDirectoryFilter("all");
    },
  );
  const [canvasOpen, setCanvasOpen] = createSignal(false);
  // Latches once the Canvas is first opened so its chunk stays unloaded on
  // 1:1 Chats and Groups that never open Canvas, while keeping mounted state
  // across accidental close or Group switches once opened.
  const [canvasOpenedOnce, setCanvasOpenedOnce] = createSignal(false);
  createEffect(
    () => canvasOpen(),
    (open) => {
      if (open) setCanvasOpenedOnce(true);
    },
  );
  const [threadId, setThreadId] = createSignal<string | null>(null);
  createEffect(
    () => ({
      open: ports.chrome.retiring() === true ? null : threadId(),
      report: ports.session.onActiveThreadChange(),
    }),
    ({ open, report }) => {
      report?.(open);
      return () => {
        if (open !== null) report?.(null);
      };
    },
  );
  createEffect(
    () => ({
      retiring: ports.chrome.retiring() === true,
      visible: !ports.team.group() || (groupView() === "stream" && !canvasOpen()),
      report: ports.session.onGroupStreamVisibleChange(),
    }),
    ({ retiring, visible, report }) => {
      if (retiring) return;
      report?.(visible);
    },
  );
  // Leaving the Group main stream, opening Canvas, or opening a Thread clears
  // Message interaction modes without moving focus.
  createEffect(
    () => {
      if (!ports.team.group()) return false;
      return groupView() !== "stream" || canvasOpen() || threadId() !== null;
    },
    (leftStream) => {
      if (!leftStream) return;
      dmInteraction.cancelPicking();
      dmInteraction.selection.end({ restoreFocus: false });
      dmInteraction.dismissHint();
    },
  );
  const [openedThreadFromBoard, setOpenedThreadFromBoard] = createSignal(false);
  const [chatTaskStatus, setChatTaskStatus] = createSignal<
    Record<string, TaskStatusEntryHydration>
  >({});
  const [chatTaskStatusLoaded, setChatTaskStatusLoaded] = createSignal(false);
  const [chatTaskStatusCovered, setChatTaskStatusCovered] = createSignal<ReadonlySet<string>>(
    new Set(),
  );
  let chatTaskStatusGeneration = 0;
  // Closing or switching a Thread disposes its view; keep the reply parts that
  // belong to that Thread for this visit of the Group. Each field has its own
  // revision so an older view's late send can reconcile a field nobody touched
  // without rolling back a replacement view's newer reply, mention, or File.
  const [threadComposerEpoch, setThreadComposerEpoch] = createSignal(0);
  const threadComposerSlots = new Map<string, ComposerContextSlot>();
  let threadUploadAbort = new AbortController();
  // Attachments held by an in-flight submit are outside the visible slot until
  // its outcome restores or releases them. The Group view still owns their
  // object URLs, including when it unmounts before that outcome arrives.
  const threadComposerStash = new Map<string, PendingAttachment>();
  let threadComposerDisposed = false;
  let threadComposerGeneration = 0;
  let threadComposerFieldRevision = 0;
  function threadComposerSlot(thread: string): ComposerContextSlot | undefined {
    threadComposerEpoch();
    return threadComposerSlots.get(thread);
  }
  function publishThreadComposer<K extends ComposerContextField>(
    thread: string,
    field: K,
    value: ComposerContext[K],
    base: number,
    options: ComposerContextPublishOptions = {},
  ): ComposerContextAccepted | null {
    if (threadComposerDisposed) return null;
    const current = threadComposerSlots.get(thread);
    if ((current?.revisions[field] ?? 0) !== base) return null;
    const generation = ++threadComposerGeneration;
    const revision = ++threadComposerFieldRevision;
    const revisions: ComposerContextRevisions = {
      ...(current?.revisions ?? { attachments: 0, mentions: 0, allBots: 0, reply: 0 }),
      [field]: revision,
    };
    const previous: ComposerContext = current?.context ?? {
      attachments: [],
      mentions: [],
      allBots: false,
      reply: null,
    };
    if (field === "attachments") {
      const next = value as PendingAttachment[];
      const nextIds = new Set(next.map((attachment) => attachment.id));
      const removed = previous.attachments.filter((attachment) => !nextIds.has(attachment.id));
      if (options.revoke === false) {
        for (const attachment of removed) threadComposerStash.set(attachment.id, attachment);
      } else {
        releasePendingAttachments(removed);
        for (const attachment of removed) threadComposerStash.delete(attachment.id);
      }
      // A restored attachment belongs to the slot again, not the send stash.
      for (const attachment of next) threadComposerStash.delete(attachment.id);
    }
    const context = {
      ...previous,
      [field]:
        field === "mentions"
          ? [...(value as string[])]
          : field === "attachments"
            ? [...(value as PendingAttachment[])]
            : value,
    } as ComposerContext;
    threadComposerSlots.set(thread, {
      context,
      generation,
      revisions,
    });
    setThreadComposerEpoch((value) => value + 1);
    return { generation, revision };
  }
  function releaseThreadComposerAttachments(attachments: readonly PendingAttachment[]): void {
    for (const attachment of attachments) threadComposerStash.delete(attachment.id);
    releasePendingAttachments(attachments);
  }
  onCleanup(
    registerClientUpdateGuard("draft", () =>
      Array.from(threadComposerSlots.values()).some((slot) => slot.context.attachments.length > 0),
    ),
  );
  onCleanup(registerClientUpdateGuard("work", () => threadComposerStash.size > 0));
  onCleanup(() => {
    threadComposerDisposed = true;
    threadUploadAbort.abort();
    for (const slot of threadComposerSlots.values()) {
      releasePendingAttachments(slot.context.attachments);
    }
    releasePendingAttachments([...threadComposerStash.values()]);
    threadComposerStash.clear();
    threadComposerSlots.clear();
  });
  // Desktop-only Thread layout. false keeps the Group and Thread side by side;
  // true expands the Thread over the conversation with a narrow Group edge.
  const [threadWide, setThreadWide] = createSignal(false);
  // Whether the workspace left for this Chat is too narrow for two panes,
  // independent of the window width. A phone is always compact.
  const [chatWidth, setChatWidth] = createSignal(0);
  const [chatNarrow, setChatNarrow] = createSignal(false);
  const compactThread = () => ports.chrome.mobile() || chatNarrow();
  const workspacePane = createWorkspacePaneWidth({ containerWidth: chatWidth });
  // Each explicit "reply here" raises a request; reading never focuses the
  // composer and opening a Thread on a phone never summons the keyboard.
  const [threadFocusRequest, setThreadFocusRequest] = createSignal(0);
  const [restoreThreadId, setRestoreThreadId] = createSignal<string | null>(null);
  const now = createNowTicker();
  const restoreTaskFocus = () => {
    const thread = restoreThreadId();
    if (thread === null) return null;
    const task = tasks().find((known) => known.thread === thread || known.root_message === thread);
    return task?.task ?? thread;
  };
  let boardFilterTrigger: HTMLButtonElement | undefined;
  const [boardArchiveVisible, setBoardArchiveVisible] = createSignal(false);
  const [groupFilterMount, setGroupFilterMount] = createSignal<HTMLElement>();
  const clearGroupFilterMount = (element: HTMLElement) => {
    setGroupFilterMount((current) => (current === element ? undefined : current));
  };
  const {
    archivedTasks,
    archivedTasksError,
    archivedTasksLoaded,
    archivedTasksLoading,
    archivedThreads,
    archivedThreadsError,
    archivedThreadsHasMore,
    archivedThreadsLoaded,
    archivedThreadsLoading,
    archivedThreadsLoadingMore,
    boardFilter,
    boardFilterOpen,
    loadArchivedTasks,
    loadArchivedThread,
    loadArchivedThreads,
    loadMoreArchivedThreads,
    loadMoreThreads,
    loadMineThreadSummaries,
    loadTasks,
    loadThreadSummaries,
    loadThreads,
    offscreenHasWaiting,
    offscreenUnreadThreads,
    restoreGroupError,
    restoringGroup,
    setBoardFilter,
    setBoardFilterOpen,
    setRestoreGroupError,
    setRestoringGroup,
    setTaskForm,
    setTasksError,
    summaries,
    summariesHasMore,
    summariesLoadingMore,
    taskForm,
    tasks,
    tasksError,
    threadView,
    threadWaitingByThread,
    unreadThreadList,
    waitingThreadIds,
  } = useGroupWorkspace(ports, {
    groupView,
    setGroupView,
    threadId,
    setThreadId,
    setOpenedThreadFromBoard,
    setThreadWide,
    setThreadFocusRequest,
    setThreadLocateRequest: (value) => setThreadLocateRequest(value),
    streamRoot: () => chatSection,
    resetThreadUpload: () => {
      threadUploadAbort.abort();
      threadUploadAbort = new AbortController();
    },
    openCanvas: () => openCanvas(),
    closeThread: (restoreFocus?: boolean) => closeThread(restoreFocus),
    hasRecordedOverlay: (conversationId) => recordedOverlay(conversationId) !== null,
    restoreRecordedOverlay: (conversationId, retiring) =>
      restoreRecordedOverlay(conversationId, retiring),
    threadCache: ports.session.threadCache,
  });

  const groupNotifications = createNotificationMuteToggle({
    muted: () => {
      const group = ports.team.group();
      return (
        group != null &&
        (ports.workspace.notificationMuted?.({ kind: "group", group: group.id }) ?? false)
      );
    },
    busy: () => {
      const group = ports.team.group();
      return (
        group != null &&
        (ports.workspace.notificationBusy?.({ kind: "group", group: group.id }) ?? false)
      );
    },
    change: (muted) => {
      const group = ports.team.group();
      if (group == null || ports.workspace.onNotificationMute === undefined) {
        return Promise.resolve(false);
      }
      return ports.workspace.onNotificationMute({ kind: "group", group: group.id }, muted);
    },
  });

  const {
    closeCanvas,
    closeGroupAction,
    closeMembers,
    closePage,
    closeThread,
    closeThreadToGroup,
    goToGroup,
    backToOrigin,
    groupPhone,
    openCanvas,
    openGroupAction,
    openMembers,
    openPage,
    openThread,
    pageDockWide,
    pageDocked,
    recordedOverlay,
    restoreRecordedOverlay,
    showPage,
  } = useChatOverlay(ports, {
    membersOpen,
    setMembersOpen,
    groupAction,
    setGroupAction,
    threadId,
    setThreadId,
    canvasOpen,
    setCanvasOpen,
    setOpenedThreadFromBoard,
    setThreadWide,
    setThreadFocusRequest,
    compactThread,
    loadThreads: (group) => {
      void loadThreads(group);
    },
    onCloseThread: () => {
      setThreadLocateRequest(null);
      setThreadWaitFocus(null);
    },
    onThreadClosed: (thread) => {
      if (groupView() === "threads" || groupView() === "board") {
        setRestoreThreadId(thread);
        return true;
      }
      return false;
    },
    onRetiring: () => {
      threadUploadAbort.abort();
      threadUploadAbort = new AbortController();
    },
    onFocusWait: (thread, id, kind) => {
      setThreadWaitFocus({
        thread,
        id,
        kind,
        seq: ++threadWaitFocusSerial,
      });
    },
  });

  // The pure projections (identity, status, composer, timeline) read a flat
  // source. The getters read the ports' accessors, so nothing is copied.
  let sendBlockedOffline = () => false;
  const source = {
    get account() {
      return ports.workspace.account();
    },
    get bot() {
      return ports.team.bot();
    },
    get chat() {
      return ports.team.chat();
    },
    get group() {
      return ports.team.group();
    },
    get bots() {
      return ports.team.bots();
    },
    get users() {
      return ports.workspace.users();
    },
    get groupApprovals() {
      return ports.session.groupApprovals();
    },
    get approvals() {
      return ports.session.approvals();
    },
    get credentials() {
      return ports.session.credentials();
    },
    get questions() {
      return ports.session.questions();
    },
    get runOriginOf() {
      return ports.session.runOriginOf;
    },
    get isSubagentRun() {
      return ports.session.isSubagentRun;
    },
    get status() {
      return ports.session.status();
    },
    get queue() {
      return ports.session.queue();
    },
    get waiting() {
      return ports.session.waiting();
    },
    get waitingRun() {
      return ports.session.waitingRun();
    },
    get localComputerId() {
      return ports.session.localComputerId();
    },
    get submitting() {
      return ports.session.submitting();
    },
    get draft() {
      return ports.session.draft();
    },
    get edits() {
      return ports.session.edits();
    },
    get retiring() {
      return ports.chrome.retiring();
    },
    get onDraft() {
      return ports.session.onDraft;
    },
    get onEdit() {
      return ports.session.onEdit;
    },
    get onSend() {
      return ports.session.onSend;
    },
    get sendBlockedOffline() {
      return sendBlockedOffline;
    },
    get quote() {
      return ports.session.quote();
    },
    get quoteRevision() {
      return ports.session.quoteRevision();
    },
    get onQuote() {
      return ports.session.onQuote;
    },
    get conversationId() {
      return ports.session.conversationId();
    },
    get error() {
      return ports.workspace.error();
    },
    get messages() {
      return ports.session.messages();
    },
    get onRefreshConversation() {
      return ports.session.onRefreshConversation;
    },
    get activity() {
      return ports.session.activity();
    },
    get activities() {
      return ports.session.activities();
    },
    get conversationLoaded() {
      return ports.session.conversationLoaded();
    },
    get conversationRevalidating() {
      return ports.session.conversationRevalidating?.() === true;
    },
    get conversationAuxSettled() {
      return ports.session.conversationAuxSettled?.() !== false;
    },
    get focus() {
      return ports.session.focus();
    },
    get focusMessage() {
      return ports.session.focusMessage();
    },
    get onFocused() {
      return ports.session.onFocused;
    },
    get onRetired() {
      return ports.chrome.onRetired;
    },
    get stopped() {
      return ports.session.stopped();
    },
    get onReadQuoteSource() {
      return ports.session.onReadQuoteSource();
    },
  };

  const identity = createChatIdentity(source);
  const status = createChatStatus(source, identity);
  const [workProgressOpen, setWorkProgressOpen] = createSignal(false);
  let workProgressTrigger: HTMLElement | undefined;
  const workPlans = () => ports.session.workPlans;
  const progressChatId = () => ports.team.chat()?.id ?? ports.session.conversationId();
  const progressSummary = () => {
    if (ports.team.group()) return null;
    const id = progressChatId();
    if (!id) return null;
    const store = workPlans();
    if (store?.hasSurface(id, null)) return store.summaryOf(id, null);
    return ports.team.chat()?.work_plan_summary ?? null;
  };
  const progressEntries = () => {
    const id = progressChatId();
    return id ? (workPlans()?.planOf(id, null)?.entries ?? null) : null;
  };
  const progressState = (): WorkProgressState => {
    const uncertain = ports.session.connectionUncertain?.() === true;
    const raw = ports.session.status();
    return workProgressStateOf({
      surface: "chat",
      chatStatus: uncertain && raw === "working" ? "idle" : raw,
    });
  };
  const progressVisible = () =>
    workProgressEntryVisible({ summary: progressSummary(), state: progressState() });
  const dockProgress = () => (!ports.team.group() && progressVisible() ? progressSummary() : null);
  const progressUpdates = () => {
    if (ports.team.group()) return [];
    const id = progressChatId();
    return id ? (workPlans()?.updatesOf(id, null) ?? []) : [];
  };
  const progressScopeTitle = () => ports.team.bot()?.name ?? ports.team.chat()?.bot_name ?? "";
  const openWorkProgress = (trigger?: HTMLElement) => {
    if (trigger) workProgressTrigger = trigger;
    setWorkProgressOpen(true);
  };
  const progressRun = () => {
    const activity = ports.session.activity();
    const run = activity?.run ?? ports.team.chat()?.active_run ?? null;
    if (run === null) return null;
    const readable =
      canReadRun(ports.session.messages(), ports.workspace.account().id, run) ||
      (activity?.acting ?? null) === ports.workspace.account().id;
    return readable ? run : null;
  };
  async function ensureWorkPlan() {
    const chat = ports.team.chat();
    const store = workPlans();
    if (!chat || !store || store.planOf(chat.id, null)) return;
    const token = store.beginRead(chat.id, null);
    try {
      const opened = await ports.workspace.commands.command("chat_open", { bot: chat.bot });
      if (opened.chat.id !== chat.id) return;
      store.applyRead(token, {
        plan: opened.work_plan ?? null,
        summary: opened.chat.work_plan_summary ?? null,
      });
    } catch {
      // The panel keeps the summary; reopening retries the detail read.
    }
  }
  async function clearWorkProgress(): Promise<string | null> {
    const id = progressChatId();
    if (!id) return t("workProgress.clearFailed");
    try {
      await ports.workspace.commands.command("work_plan_clear", { chat: id });
      workPlans()?.clear(id, null);
      return null;
    } catch (reason) {
      return messageFor(reason);
    }
  }
  createTrackedEffect(() => {
    const store = workPlans();
    if (!store) return;
    store.seedThreads([...summaries(), ...archivedThreads()]);
    store.seedTasks([...tasks(), ...archivedTasks()]);
  });
  createTrackedEffect(() => {
    if (progressSummary() === null) setWorkProgressOpen(false);
  });
  // A spoken answer is accepted only when the Question is the Chat's sole
  // pending wait; any other known wait leaves the Card as the only answer.
  const canAnswerQuestionAloud = () => {
    if (ports.team.group()) return false;
    const questions = Object.values(ports.session.questions()).filter(
      (question) => !question.decision && !question.expired && !question.closed,
    );
    if (questions.length !== 1 || questions[0]?.acting !== ports.workspace.account().id)
      return false;
    if (status.waiting().length > 0) return false;
    if (ports.session.credentials().some((request) => !isRequestClosed(request))) return false;
    if (status.controlRequest() !== null) return false;
    if (status.waitingReason() === "control_request" || status.waitingReason() === "control")
      return false;
    return true;
  };
  const unavailable = () => ports.team.chat()?.bot_usable === false;
  const canOpenWaitInPlace = (wait: TaskOpenWaitFocus): boolean => {
    if (ports.team.group()) return false;
    const kind = wait.kind === "control" ? "control_request" : wait.kind;
    return (ports.workspace.attentionEntries() ?? []).some(
      (entry) => attentionId(entry) === wait.id && entry.kind === kind,
    );
  };

  // A 1:1 Chat opened from a link or a reload may not have read the Computer
  // list yet. When its Bot's Hosted Computer queues, or a failed Run says the
  // queue could not start it, the hint needs that list to recognize the
  // reader's online Local Computer; read it once for this Chat and reason.
  let queueComputerRead = "";
  createEffect(
    () => {
      if (ports.team.group() || ports.chrome.retiring()) return null;
      if (!ports.workspace.onRefreshComputers || (ports.session.computers()?.length ?? 0) > 0)
        return null;
      const queued = hostedWorkerState(ports.session.computer(), false) === "queued";
      const exhausted =
        !queued &&
        [ports.session.activity(), ...(ports.session.activities() ?? [])].some(
          (entry) => entry?.failed === true && failureLooksLikeQueueExhausted(runFailure(entry)),
        );
      if (!queued && !exhausted) return null;
      return `${ports.session.conversationId()}:${queued ? "queued" : "exhausted"}`;
    },
    (key) => {
      if (key === null || queueComputerRead === key) return;
      queueComputerRead = key;
      void Promise.resolve(ports.workspace.onRefreshComputers?.()).catch(() => {});
    },
  );

  // Keep embedded Task Status Cards in sync with live WebSocket Task events
  // using bounded `task_status_refresh` batches instead of N `task_show` calls.
  const TASK_STATUS_REFRESH_BATCH = 40;
  const chunked = <T,>(items: readonly T[], size: number): T[][] => {
    const chunks: T[][] = [];
    for (let index = 0; index < items.length; index += size) {
      chunks.push(items.slice(index, index + size));
    }
    return chunks;
  };
  const chatTaskTargets = createMemo(() => {
    const tasks: string[] = [];
    const threads: Array<{ group: string; thread: string }> = [];
    const addTask = (id: string | undefined) => {
      if (id && !tasks.includes(id)) tasks.push(id);
    };
    const addThread = (group: string, thread: string) => {
      if (!threads.some((item) => item.group === group && item.thread === thread)) {
        threads.push({ group, thread });
      }
    };
    for (const message of ports.session.messages()) {
      const card = message.card;
      if (!card) continue;
      if (card.kind === TASK_REF_CARD_KIND) {
        const reference = taskRefCardReference(card);
        if (reference) addTask(reference.task);
      } else if (card.kind === TASK_LIST_CARD_KIND) {
        const input = parseTaskListCardInput(card);
        if (!input) continue;
        for (const item of input.items) {
          if (item.kind === "task") addTask(item.task);
          else addThread(item.group, item.thread);
        }
      } else if (card.kind === TASK_DETAIL_CARD_KIND) {
        const input = parseTaskDetailCardInput(card);
        if (input) addTask(input.task);
      }
    }
    return { tasks, threads };
  });
  let chatTaskStatusTimer: ReturnType<typeof setTimeout> | null = null;
  const clearChatTaskStatusTimer = () => {
    if (chatTaskStatusTimer !== null) {
      clearTimeout(chatTaskStatusTimer);
      chatTaskStatusTimer = null;
    }
  };
  onCleanup(() => {
    chatTaskStatusGeneration += 1;
    clearChatTaskStatusTimer();
  });
  const chatUnhydratedTargets = createMemo(() => {
    const covered = chatTaskStatusCovered();
    const tasks: string[] = [];
    const threads: Array<{ group: string; thread: string }> = [];
    const addTask = (id: string | undefined) => {
      if (id && !tasks.includes(id)) tasks.push(id);
    };
    const addThread = (group: string, thread: string) => {
      if (!threads.some((item) => item.group === group && item.thread === thread)) {
        threads.push({ group, thread });
      }
    };
    for (const message of ports.session.messages()) {
      const card = message.card;
      if (!card) continue;
      const hydration = message.task_status;
      const hydrated = (predicate: (entry: TaskStatusEntryHydration) => boolean) =>
        hydration?.items.some(predicate) === true;
      if (card.kind === TASK_REF_CARD_KIND) {
        const reference = taskRefCardReference(card);
        if (!reference) continue;
        const key = `task:${reference.task}`;
        if (covered.has(key)) continue;
        if (!hydrated((entry) => entry.kind === "task" && entry.task === reference.task)) {
          addTask(reference.task);
        }
      } else if (card.kind === TASK_LIST_CARD_KIND) {
        const input = parseTaskListCardInput(card);
        if (!input) continue;
        for (const item of input.items) {
          const key =
            item.kind === "task"
              ? `task:${item.task ?? ""}`
              : `thread:${item.group}:${item.thread}`;
          if (covered.has(key)) continue;
          if (item.kind === "task") {
            if (!hydrated((entry) => entry.kind === "task" && entry.task === item.task)) {
              addTask(item.task);
            }
          } else if (
            !hydrated(
              (entry) =>
                entry.kind === "thread" &&
                entry.group === item.group &&
                entry.thread === item.thread,
            )
          ) {
            addThread(item.group, item.thread);
          }
        }
      } else if (card.kind === TASK_DETAIL_CARD_KIND) {
        const input = parseTaskDetailCardInput(card);
        if (!input) continue;
        const key = `task:${input.task}`;
        if (covered.has(key)) continue;
        if (!hydrated((entry) => entry.kind === "task" && entry.task === input.task)) {
          addTask(input.task);
        }
      }
    }
    return { tasks, threads };
  });
  createEffect(
    () => {
      const targets = chatTaskTargets();
      const unhydrated = chatUnhydratedTargets();
      return [
        ports.session.conversationId(),
        ports.chrome.retiring() === true,
        JSON.stringify(targets),
        ports.workspace.taskEvents() ?? 0,
        targets,
        unhydrated,
        JSON.stringify(unhydrated),
      ] as const;
    },
    ([conversationId, retiring, key, events, targets, unhydrated, unhydratedKey], previous) => {
      const initial = previous === undefined;
      const switched = initial || previous[0] !== conversationId;
      const hasTargets = targets.tasks.length > 0 || targets.threads.length > 0;
      const hasUnhydrated = unhydrated.tasks.length > 0 || unhydrated.threads.length > 0;
      if (switched || !hasTargets) {
        chatTaskStatusGeneration += 1;
        clearChatTaskStatusTimer();
        setChatTaskStatus({});
        setChatTaskStatusLoaded(false);
        if (untrack(() => chatTaskStatusCovered().size > 0)) {
          setChatTaskStatusCovered(new Set<string>());
        }
      }
      if (retiring) {
        chatTaskStatusGeneration += 1;
        clearChatTaskStatusTimer();
        return;
      }
      if (!hasTargets) return;
      // On a conversation switch, `chat_read` already enriched embedded Task
      // Status Cards; only a cached live Card with no hydration needs a refresh.
      if (switched && !hasUnhydrated) return;
      const previousKey = previous?.[2];
      const previousEvents = previous?.[3];
      const previousUnhydratedKey = previous?.[6];
      const targetsChanged = previousKey !== key;
      const eventsAdvanced = previous !== undefined && events > 0 && events !== previousEvents;
      const unhydratedChanged = previous !== undefined && previousUnhydratedKey !== unhydratedKey;
      if (
        !eventsAdvanced &&
        !(hasUnhydrated && (switched || targetsChanged || unhydratedChanged))
      ) {
        return;
      }
      const current = ++chatTaskStatusGeneration;
      clearChatTaskStatusTimer();
      chatTaskStatusTimer = setTimeout(() => {
        chatTaskStatusTimer = null;
        if (current !== chatTaskStatusGeneration) return;
        const payloads: Array<{
          tasks?: string[];
          threads?: Array<{ group: string; thread: string }>;
        }> = [];
        for (const tasks of chunked(targets.tasks, TASK_STATUS_REFRESH_BATCH)) {
          payloads.push({ tasks });
        }
        for (const threads of chunked(targets.threads, TASK_STATUS_REFRESH_BATCH)) {
          payloads.push({ threads });
        }
        const requested = new Set<string>();
        for (const task of targets.tasks) requested.add(`task:${task}`);
        for (const thread of targets.threads) {
          requested.add(`thread:${thread.group}:${thread.thread}`);
        }
        void Promise.all(
          payloads.map((payload) =>
            ports.workspace.commands.command("task_status_refresh", payload),
          ),
        )
          .then((results) => {
            if (current !== chatTaskStatusGeneration) return;
            const next: Record<string, TaskStatusEntryHydration> = {};
            for (const result of results) {
              for (const entry of result?.items ?? []) {
                const entryKey =
                  entry.kind === "task"
                    ? `task:${entry.task ?? ""}`
                    : `thread:${entry.group}:${entry.thread}`;
                next[entryKey] = entry;
              }
            }
            setChatTaskStatus(next);
            setChatTaskStatusCovered(requested);
            setChatTaskStatusLoaded(true);
          })
          .catch(() => {});
      }, 80);
    },
  );
  const groupThreadsKey = createMemo(() => {
    const group = ports.team.group();
    if (!group) return null;
    const backgroundKey = (group.background ?? [])
      .map((item) => `${item.subagent}:${item.run}:${item.status}`)
      .sort()
      .join(",");
    const runsKey = (group.active_runs ?? [])
      .map((item) => `${item.run}:${item.status}:${item.thread_id ?? ""}`)
      .sort()
      .join(",");
    return [
      group.id,
      group.status,
      ports.session.messages().at(-1)?.id ?? "",
      ports.session.status(),
      ports.session.groupStateVersion?.() ?? 0,
      // A Subagent or Thread Run changing is a change the Group's own status
      // may not carry, so the Thread list reads again for it.
      backgroundKey,
      runsKey,
      ports.workspace.taskEvents(),
    ].join("\0");
  });
  createEffect(groupThreadsKey, (key) => {
    if (key === null) return;
    const groupId = key.slice(0, key.indexOf("\0"));
    void loadThreads(groupId);
  });

  function taskStatusForMessage(message: Message): TaskStatusHydration | null | undefined {
    const card = message.card;
    if (!card) return undefined;
    const loaded = chatTaskStatusLoaded();
    const covered = chatTaskStatusCovered();
    const cached = chatTaskStatus();
    const server = message.task_status;
    if (card.kind === TASK_REF_CARD_KIND) {
      const reference = taskRefCardReference(card);
      if (!reference) return undefined;
      const key = `task:${reference.task}`;
      if (loaded && covered.has(key)) {
        const entry = cached[key];
        return entry ? { items: [entry], hidden: false } : null;
      }
      const entry = server?.items.find(
        (item) => item.kind === "task" && item.task === reference.task,
      );
      return entry ? { items: [entry], hidden: false } : null;
    }
    if (card.kind === TASK_LIST_CARD_KIND) {
      if (taskListCardHasEmptyItems(card) || server?.hidden === true) {
        return { items: [], hidden: true };
      }
      const input = parseTaskListCardInput(card);
      if (!input) return undefined;
      const items: TaskStatusEntryHydration[] = [];
      for (const item of input.items) {
        const key =
          item.kind === "task" ? `task:${item.task ?? ""}` : `thread:${item.group}:${item.thread}`;
        if (loaded && covered.has(key)) {
          const entry = cached[key];
          if (entry) items.push(entry);
          continue;
        }
        const entry = server?.items.find((candidate) =>
          item.kind === "task"
            ? candidate.kind === "task" && candidate.task === item.task
            : candidate.kind === "thread" &&
              candidate.group === item.group &&
              candidate.thread === item.thread,
        );
        if (entry) items.push(entry);
      }
      return { items, hidden: items.length === 0 };
    }
    if (card.kind === TASK_DETAIL_CARD_KIND) {
      const input = parseTaskDetailCardInput(card);
      if (!input) return undefined;
      const key = `task:${input.task}`;
      if (loaded && covered.has(key)) {
        const entry = cached[key];
        return entry ? { items: [entry], hidden: false } : { items: [], hidden: true };
      }
      if (server?.hidden === true) return { items: [], hidden: true };
      const entry = server?.items.find((item) => item.kind === "task" && item.task === input.task);
      return entry ? { items: [entry], hidden: false } : null;
    }
    return undefined;
  }

  // A search result or another surface asks for one Page of this conversation
  // to open in its viewer. The request lands here so an open Chat opens the
  // Page at once and a Chat that mounts for it opens it as it arrives. It is
  // consumed once: reopening the conversation never reopens the Page.
  createEffect(
    () => {
      const group = ports.team.group();
      if (!group) return null;
      return [group.id, ports.session.messages().at(-1)?.id, ports.workspace.taskEvents()] as const;
    },
    (state) => {
      if (state === null) return;
      void loadTasks(state[0]);
      if (untrack(archivedTasksLoaded)) void loadArchivedTasks(state[0], true);
      if (untrack(archivedThreadsLoaded)) void loadArchivedThreads(state[0], true);
    },
  );
  // A Group reply named by a deep link belongs to its Thread. Open that Thread
  // to read it instead of appending the reply to the root stream.
  createEffect(
    () => {
      const focus = ports.session.focusMessage();
      if (!ports.team.group() || !focus) return null;
      const message = ports.session.messages().find((candidate) => candidate.id === focus);
      return message?.thread_id && message.thread_id !== message.id ? message.thread_id : null;
    },
    (thread) => {
      if (!thread || ports.chrome.retiring()) return;
      untrack(() => openThread(thread, false, false, { history: "replace" }));
    },
  );

  const streamMessages = (): Message[] => {
    if (!ports.team.group()) return ports.session.messages();
    return ports.session
      .messages()
      .filter((message) => !message.thread_id || message.thread_id === message.id);
  };

  const taskTitles = (): Record<string, string> => {
    const titles: Record<string, string> = {};
    for (const summary of summaries()) {
      if (summary.thread.preview) titles[summary.thread.id] = summary.thread.preview;
    }
    for (const summary of archivedThreads()) {
      if (summary.thread.preview) titles[summary.thread.id] = summary.thread.preview;
    }
    for (const message of ports.session.messages()) {
      const line = message.text.split("\n")[0]?.trim() || cardSummary(message.card);
      if (line) titles[message.id] = line;
    }
    return titles;
  };

  // The fold store and audio playback registry last for this mounted Chat, so
  // a locate can open its hidden row and return can fold it back, and the
  // header pauses only this Chat's own audio instances.
  const foldController = createFoldController();
  const audioPlayback = createAudioPlaybackController();
  // A Library locate waits until the overview/sidebar that asked is gone, so
  // the target is no longer behind an inert overlay or a docked pane. The
  // request names its Conversation; a request for another one is dropped.
  let handledLocate = 0;
  // Leaving the Chat stops its audio and hides the header entry; the next
  // Chat has its own registry, so its header never touches this one.
  createEffect(
    () => ports.chrome.retiring() === true,
    (retiring) => {
      if (retiring) {
        untrack(() => audioPlayback.pauseAll());
      }
    },
  );
  createEffect(
    () => ports.session.conversationId(),
    (conversation, previous) => {
      if (previous === undefined || previous === conversation) return;
      untrack(() => audioPlayback.pauseAll());
    },
  );

  const timeline = createMessageTimeline(
    source,
    status,
    streamMessages,
    () => {
      if (threadId() !== null) return null;
      const overlay = recordedOverlay(ports.session.conversationId());
      if (overlay && "thread" in overlay && overlay.thread) return null;
      return ports.session.focusMessage();
    },
    () => foldController,
    () => voiceWaitKind(),
  );
  const mobileChrome = () => ports.chrome.mobile() === true && !ports.team.group();
  createChromeDepth({
    enabled: mobileChrome,
    root: () => conversationEl(),
    dock: () => dockEl(),
    stream: () => conversationEl()?.querySelector<HTMLElement>(".chat__stream") ?? undefined,
    onDepth: (top, dock) => timeline.setChromeDepth(top, dock),
  });
  createEffect(
    () => {
      const request = ports.session.locate();
      if (!request || ports.chrome.retiring() === true) return null;
      if (request.request === handledLocate) return null;
      if (request.chatId !== ports.session.conversationId()) return null;
      if (ports.chrome.sidebarOpen()) return null;
      return request;
    },
    (request) => {
      if (!request) return;
      handledLocate = request.request;
      ports.session.onLocateHandled?.(request.request);
      void untrack(() => timeline.locate(request));
    },
  );

  function sendFromGroup(
    text: string,
    files: File[],
    route?: Parameters<ChatViewProps["session"]["onSend"]>[2],
    inFlightMode?: Parameters<ChatViewProps["session"]["onSend"]>[3],
    options?: Parameters<ChatViewProps["session"]["onSend"]>[5],
  ) {
    return ports.session.onSend(
      text,
      files,
      route,
      inFlightMode,
      () => {
        const group = ports.team.group();
        if (group) void loadThreads(group.id);
      },
      options,
    );
  }

  function sendFromView(...args: Parameters<ChatViewProps["session"]["onSend"]>) {
    if (!ports.team.group()) return ports.session.onSend(...args);
    return sendFromGroup(args[0], args[1], args[2], args[3], args[5]);
  }

  const {
    activeDeploymentModelBlocked,
    allowPersonalProviders,
    canSwitchModel,
    connectionAvailable,
    emptyOnboarding,
    firstRunWelcome,
    hasDeploymentModels,
    hasModelChoice,
    justConnected,
    modelBlockedPlaceholder,
    modelReadiness,
    modelsLoaded,
    personalModelDisabled,
    personalModelsAllowed,
    privateOwnBot,
    quotaStatus,
    sendBlockedOffline: readSendBlockedOffline,
    setDismissedQuotaKey,
    spaceDefault,
    visibleQuotaBanner,
  } = useChatModelQuota(ports, {
    hasContent: () => timeline.hasContent(),
    focusComposer: () => composer.focus(),
  });
  sendBlockedOffline = readSendBlockedOffline;

  let chatSection: HTMLElement | undefined;
  onSettled(() => {
    if (!chatSection || typeof ResizeObserver !== "function") return;
    const measure = (width: number) => {
      setChatWidth(width);
      setChatNarrow(width < 840);
    };
    measure(chatSection.getBoundingClientRect().width);
    const observer = new ResizeObserver((entries) => {
      const entry = entries[0];
      if (entry) measure(entry.contentRect.width);
    });
    observer.observe(chatSection);
    return () => observer.disconnect();
  });

  // The composer's Model value owns the chooser; the onboarding prompt asks
  // that same control to open. With no mounted, enabled chooser, the Bot's own
  // settings stay the way to change the Model.
  const modelPicker: ModelPickerHandle = {};

  function switchUnavailableModel() {
    if (modelPicker.open?.() === true) return;
    (ports.actions.onBotSettings() ?? ports.actions.onBot)();
  }

  const modelChoice = {
    needs: () => hasModelChoice(),
    open: () => switchUnavailableModel(),
  };

  const composer = createComposer(
    source,
    identity,
    timeline.joinFoot,
    sendFromView,
    // A single Chat's Bot is not ready to send while its Model list is still
    // loading or its Model cannot run; only the press opens the chooser in
    // the one case above. A Group does not depend on that list. The Space's
    // own admission stays the final guard.
    () => modelReadiness() !== "ready" || (!ports.team.group() && !modelsLoaded()),
    undefined,
    modelChoice,
    () => modelBlockedPlaceholder() === undefined,
  );
  const nextPrompt = createNextPromptController({
    commands: ports.workspace.commands,
    accountId: () => ports.workspace.account().id,
    chatId: () => ports.team.chat()?.id ?? ports.team.group()?.id ?? null,
    thread: () => null,
    messages: () => ports.session.messages(),
    group: () => ports.team.group() ?? null,
    archived: () => ports.team.group()?.archived === true,
    busy: () => ports.session.busy() || ports.session.submitting(),
    approvals: () => ports.session.approvals(),
    credentials: () => ports.session.credentials(),
    questions: () => ports.session.questions(),
    controlPending: () => status.controlRequest() !== null,
    isBoard: () => {
      const id = ports.team.chat()?.id ?? ports.team.group()?.id ?? null;
      return (
        id !== null && (ports.workspace.boards()?.some((board) => board.board === id) ?? false)
      );
    },
    draft: () => ports.session.draft(),
    attachmentsCount: () => composer.attachments().length,
    mentionOpen: () => composer.mentionOpen(),
    visible: () => ports.chrome.retiring() !== true,
  });
  // Setup replaces only an unused composer. An unconfirmed first send can
  // leave both the draft and the stream empty while Check status is needed.
  const hideComposer = () =>
    ports.team.group()?.archived === true ||
    (firstRunWelcome() &&
      ports.session.draft() === "" &&
      composer.attachments().length === 0 &&
      composer.quote() == null &&
      composer.unconfirmed() === null);
  const openedThread = () => {
    return ports.team.group() && threadId() !== null ? threadId() : null;
  };
  // A deep-linked archived Thread is absent from the active summaries; load
  // the archived Thread and Task lists once so ThreadView knows its archive
  // state instead of rendering a stale active Thread.
  createEffect(
    () => {
      const group = ports.team.group();
      const thread = openedThread();
      if (!group || thread === null) return null;
      const threadsView = threadView();
      if (!threadsView.loaded) return null;
      if (threadsView.threads.some((summary) => summary.thread.id === thread)) return null;
      return group.id;
    },
    (groupId) => {
      if (groupId === null) return;
      if (!untrack(archivedThreadsLoaded) && !untrack(archivedThreadsLoading)) {
        void loadArchivedThreads(groupId);
      }
      if (!untrack(archivedTasksLoaded) && !untrack(archivedTasksLoading)) {
        void loadArchivedTasks(groupId);
      }
      // The archived directory pages, so the deep-linked Thread may sit past
      // its first page: read that one Thread by id so the open view still
      // knows its summary and archive state.
      const thread = untrack(threadId);
      if (thread !== null) void loadArchivedThread(groupId, thread);
    },
  );
  // A one-time request from the roster's write entry focuses the real editor
  // once it is mounted, then clears so it can never fire again later.
  createEffect(
    () => {
      const request = ports.session.composerFocusRequest?.();
      if (!request) return null;
      if (ports.chrome.retiring()) return null;
      if (ports.session.conversationId() !== request.chat) return null;
      const loadState =
        ports.session.conversationLoadState?.() ??
        (ports.session.conversationLoaded() ? "ready" : "loading");
      if (loadState !== "ready") return null;
      return {
        request: request.request,
        mounted: composer.mounted(),
        blocked: unavailable() || hideComposer() || openedThread() !== null,
      };
    },
    (state) => {
      if (state === null) return;
      if (!state.mounted) {
        if (state.blocked) ports.session.onComposerFocusHandled?.(state.request);
        return;
      }
      ports.session.onComposerFocusHandled?.(state.request);
      if (!state.blocked) composer.focus(true);
    },
  );
  // A single Chat shows a known upload failure beside the draft it will retry,
  // so the top Banner stays for errors the composer does not own. A lost
  // receipt has its own notice beside the composer, but that notice must not
  // hide a later failure (a stop, an approval, a refresh) once the send is
  // delivered; only the upload failure belongs to the composer. A Group keeps
  // the shared Banner path.
  const [threadOwnsError, setThreadOwnsError] = createSignal(false);
  createEffect(
    () => openedThread(),
    (thread) => {
      if (thread === null) setThreadOwnsError(false);
    },
  );
  const composerOwnsError = () =>
    composer.uploading() ||
    (!ports.team.group() && composer.sendFailure() === "upload") ||
    composer.sendFailure() === "file_too_large" ||
    (ports.workspace.error() != null && composer.dismissedError() === ports.workspace.error()) ||
    (openedThread() !== null && threadOwnsError());
  const [exportBusy, setExportBusy] = createSignal(false);
  const [exportStatus, setExportStatus] = createSignal<string | null>(null);
  const [exportError, setExportError] = createSignal<string | null>(null);
  let exportGeneration = 0;
  onCleanup(() => {
    exportGeneration += 1;
  });
  createEffect(
    () => ports.session.conversationId(),
    () => {
      exportGeneration += 1;
      setExportBusy(false);
      setExportStatus(null);
      setExportError(null);
    },
  );
  async function exportActiveGroup(): Promise<void> {
    const group = ports.team.group();
    if (!group || exportBusy()) return;
    const current = ++exportGeneration;
    setExportBusy(true);
    setExportStatus(null);
    setExportError(null);
    const groupId = group.id;
    const exportFileName = `${group.name.trim() || "group"}.md`;
    try {
      const result = await exportConversation(groupId, exportFileName);
      if (current !== exportGeneration || ports.session.conversationId() !== groupId) return;
      if (!result.ok) {
        setExportError(result.error ?? t("chat.export.failed"));
      } else if (result.saved && !result.canceled) {
        setExportStatus(
          result.path ? t("chat.export.savedPath", { path: result.path }) : t("chat.export.saved"),
        );
      }
    } finally {
      if (current === exportGeneration) setExportBusy(false);
    }
  }

  function chooseGroupView(view: GroupView) {
    if (!ports.team.group()) return;
    if (view === "canvas") {
      openCanvas();
      return;
    }
    setRestoreThreadId(null);
    const next: GroupMainView =
      view === "threads" ? "threads" : view === "board" ? "board" : "stream";
    const group = ports.team.group();
    if (!group) return;
    writeGroupViewPreference(ports.workspace.account().id, group.id, next);
    if (next === groupView()) return;
    setGroupView(next);
    if (threadId() !== null) closeThread(false);
  }

  async function restoreArchivedGroup(): Promise<string | null> {
    if (restoringGroup() || !ports.team.onRestoreGroup) return null;
    setRestoringGroup(true);
    setRestoreGroupError(null);
    const refused = await ports.team.onRestoreGroup();
    setRestoringGroup(false);
    if (refused !== null) setRestoreGroupError(refused);
    return refused;
  }

  const threadReplyCountOf = (task: TaskView): number =>
    summaries().find(
      (item) => item.thread.id === task.thread || item.thread.id === task.root_message,
    )?.thread.reply_count ?? 0;

  const groupBoardRequestEntries = createMemo(() =>
    ports.team.group() ? taskRequestEntries(ports.workspace.attentionEntries() ?? [], tasks()) : {},
  );
  const groupBoardDependentsByTask = createMemo(() => {
    const counts: Record<string, number> = {};
    for (const task of tasks()) {
      if (task.state === "completed" || task.state === "canceled") continue;
      for (const need of task.needs) {
        counts[need] = (counts[need] ?? 0) + 1;
      }
    }
    return counts;
  });
  const boardFilterSummary = () => {
    const filter = boardFilter();
    const parts: string[] = [];
    if (filter.notRunning === true) {
      parts.push(t("task.filter.notRunning"));
    }
    if (filter.assignee !== null) {
      if (filter.assignee === "") {
        parts.push(t("task.unassigned"));
      } else {
        const bots = ports.team.bots() ?? [];
        const bot = bots.find((known) => known.id === filter.assignee);
        const deleted = ports.team
          .group()
          ?.deleted_bots?.find((known) => known.bot === filter.assignee);
        parts.push(
          bot
            ? botDisplayName(bot, bots, [])
            : deleted
              ? t("group.botDeleted", { name: deleted.name })
              : t("boards.task.botUnavailable"),
        );
      }
    }
    parts.push(...filter.tags);
    return parts.join(" · ");
  };
  const boardFilterButton = () => (
    <IconButton
      ref={(element) => {
        boardFilterTrigger = element;
      }}
      class="board-lanes__filter-button"
      data-filter-active={taskFilterActive(boardFilter()) ? "true" : undefined}
      variant="ghost"
      size="sm"
      icon="filter"
      label={taskFilterActive(boardFilter()) ? t("task.filter.active") : t("task.filter.entry")}
      ariaHasPopup="dialog"
      ariaExpanded={boardFilterOpen()}
      onClick={() => setBoardFilterOpen(true)}
    />
  );
  // The active-task filter only has a target while the Group Board shows its
  // active tasks: not on the archived view and not on an unfiltered empty board.
  const boardFilterAvailable = () =>
    !boardArchiveVisible() && (tasks().length > 0 || taskFilterActive(boardFilter()));
  const archiveReturnFallback = (): HTMLElement | undefined => {
    const container = chatSection;
    if (!container?.isConnected) return undefined;
    const candidates = container.querySelectorAll<HTMLElement>(
      '[data-group-views] .segmented__item[tabindex="0"], .chat__head .chat__group-switch .segmented__item[tabindex="0"]',
    );
    for (const candidate of candidates) {
      if (candidate.closest(".sr-only")) continue;
      const rect = candidate.getBoundingClientRect();
      if (rect.width > 0 && rect.height > 0) return candidate;
    }
    return undefined;
  };

  const hasTrackTargetsFromChat = () =>
    !ports.team.group() &&
    (ports.team.onCreateBoard !== undefined ||
      (ports.workspace.groups() ?? []).some(
        (known) => known.archived !== true && canPostGroup(known, ports.workspace.account()),
      ) ||
      (ports.workspace.boards() ?? []).some(
        (known) =>
          known.standalone !== false &&
          !known.archived &&
          canPostBoard(known, ports.workspace.account()),
      ));

  // One process list and one coding-conversation layer per Chat surface: the
  // header summary and menu, message entries, directory, and reader all read
  // these rows instead of subscribing again.
  const processList = createProcessList(ports.workspace.commands, () => ({
    chat: ports.session.conversationId(),
  }));
  const runningProcessesByThread = createMemo(() =>
    runningProcessCountsByThread(processList.running()),
  );
  const summaryByThread = createMemo(() => {
    const map = new Map<string, ThreadSummary>();
    for (const item of summaries()) {
      map.set(item.thread.id, item);
    }
    return map;
  });
  // Threads other surfaces name (Tasks, the open Thread, unread, waiting, and
  // draft Threads, running processes, active Runs, and the "mine" filter) are
  // read by id so they stay complete without loading the whole directory.
  const referencedThreadIds = createMemo<string[]>(() => {
    const group = ports.team.group();
    if (!group) return [];
    const ids = new Set<string>();
    const add = (id: string | null | undefined) => {
      if (id) ids.add(id);
    };
    for (const task of tasks()) {
      add(task.thread);
      add(task.root_message);
    }
    for (const task of archivedTasks()) {
      add(task.thread);
      add(task.root_message);
    }
    add(threadId());
    for (const id of Object.keys(ports.session.unreadThreads() ?? {})) add(id);
    for (const id of threadWaitingByThread().keys()) add(id);
    for (const id of Object.keys(ports.session.threadDrafts() ?? {})) add(id);
    for (const item of processList.running()) {
      if (item.thread && (item.chat === undefined || item.chat === group.id)) add(item.thread);
    }
    for (const run of group.active_runs ?? []) add(run.thread_id);
    return [...ids].sort().slice(0, MAX_REFERENCED_THREAD_IDS);
  });
  const referencedThreadRequest = createMemo(() => {
    const group = ports.team.group();
    if (!group) return null;
    const ids = referencedThreadIds();
    // The first-page read settling is part of the key: before it lands, the
    // referenced set can name Threads its page is about to bring, and after
    // it lands the page's rows are no longer read by id.
    return {
      group: group.id,
      ids,
      key: `${group.id}\0${threadView().loading ? "1" : "0"}\0${ids.join("\0")}`,
    };
  });
  const referencedThreadKey = createMemo(() => referencedThreadRequest()?.key ?? null);
  createEffect(referencedThreadKey, (key) => {
    if (key === null) return;
    const request = untrack(referencedThreadRequest);
    if (request === null) return;
    // The hook keeps only the Threads this set names and reads the missing
    // ones, so a reference that went away leaves the list with it.
    void loadThreadSummaries(request.group, request.ids);
  });
  const mineThreadIds = createMemo<string[]>(() => {
    const group = ports.team.group();
    if (!group || threadDirectoryFilter() !== "mine") return [];
    return [...new Set(ports.session.participatedThreadIds() ?? [])].sort();
  });
  const mineThreadKey = createMemo(() => {
    const group = ports.team.group();
    if (!group) return null;
    return `${group.id}\0${threadView().loading ? "1" : "0"}\0${mineThreadIds().join("\0")}`;
  });
  createEffect(mineThreadKey, (key) => {
    if (key === null) return;
    const groupId = untrack(() => ports.team.group()?.id ?? null);
    if (groupId === null) return;
    void loadMineThreadSummaries(groupId, untrack(mineThreadIds));
  });
  const groupTaskLiveOf = (task: TaskView): TaskLiveInfo | null => {
    const summary = summaryByThread().get(task.thread) ?? summaryByThread().get(task.root_message);
    const group = ports.team.group();
    const runSignals = groupThreadRunSignals(group, [task.thread, task.root_message]);
    return resolveTaskLiveInfo({
      task,
      summary,
      waiting: (groupBoardRequestEntries()[task.task]?.length ?? 0) > 0,
      groupActiveRun: runSignals.running,
      groupWaitingRun: runSignals.waiting,
      runningProcesses: Math.max(
        runningProcessesByThread().get(task.thread) ?? 0,
        runningProcessesByThread().get(task.root_message) ?? 0,
      ),
      liveSourcesReady: threadView().loaded && summary !== undefined && processList.ready(),
      connectionUncertain: ports.session.connectionUncertain?.() === true,
    });
  };
  const groupNotRunningCount = createMemo(
    () => tasks().filter((task) => isLiveInfoNotRunning(task, groupTaskLiveOf(task), now())).length,
  );
  const codingOptions = createMemo(() =>
    codingDirectoryOptions({
      chat: ports.session.conversationId(),
      group: ports.team.group() != null,
      bot: ports.team.bot(),
      bots: ports.team.bots(),
      computers: ports.session.computers(),
      messages: ports.session.messages(),
      summaries: summaries(),
      tasks: tasks(),
    }),
  );
  const hostCodingScope = (): CodingScope => ({ chat: ports.session.conversationId() });
  const codingOriginLoaded = (origin: string) =>
    ports.session
      .messages()
      .some(
        (message) =>
          message.id === origin &&
          (!ports.team.group() || !message.thread_id || message.thread_id === message.id),
      );
  function focusChatControl(): HTMLElement | undefined {
    const root = chatSection;
    if (!root) return undefined;
    return (
      root.querySelector<HTMLElement>(
        ".chat__name, .chat__name--group, .chat__group-more, .chat__more, .chat__back",
      ) ?? undefined
    );
  }
  function findChatMessage(messageId: string): HTMLElement | null {
    const stream = chatSection?.querySelector<HTMLElement>(".chat__stream");
    if (!stream) return null;
    for (const article of stream.querySelectorAll<HTMLElement>("article[data-message]")) {
      if (article.dataset.message === messageId && article.isConnected) return article;
    }
    return null;
  }
  const [codingNote, setCodingNote] = createSignal<string | null>(null);
  let codingNoteTimer: number | undefined;
  onCleanup(() => {
    if (codingNoteTimer !== undefined) window.clearTimeout(codingNoteTimer);
  });
  function showCodingNote(text: string) {
    setCodingNote(text);
    if (codingNoteTimer !== undefined) window.clearTimeout(codingNoteTimer);
    codingNoteTimer = window.setTimeout(() => {
      codingNoteTimer = undefined;
      setCodingNote(null);
    }, 2_600);
  }
  let threadLocateSerial = 0;
  const [threadLocateRequest, setThreadLocateRequest] = createSignal<{
    thread: string;
    message: string;
    seq: number;
  } | null>(null);
  let threadWaitFocusSerial = 0;
  const [threadWaitFocus, setThreadWaitFocus] = createSignal<{
    thread: string;
    id: string;
    kind: AttentionEntry["kind"];
    seq: number;
  } | null>(null);
  function returnToChatMessage(origin: string) {
    if (ports.team.group() && groupView() !== "stream") setGroupView("stream");
    queueMicrotask(() => {
      const target = findChatMessage(origin);
      if (!target) {
        focusChatControl()?.focus({ preventScroll: true });
        return;
      }
      if (typeof target.scrollIntoView === "function") target.scrollIntoView({ block: "center" });
      else {
        const stream = target.closest<HTMLElement>(".chat__stream");
        if (stream) stream.scrollTop = Math.max(0, target.offsetTop - stream.clientHeight / 2);
      }
      target.focus({ preventScroll: true });
      showCodingNote(t("chat.coding.located"));
    });
  }
  function returnToChatContainer(entry: CodingEntry, origin: string | null) {
    if (ports.team.group() && entry.thread) {
      if (origin !== null) {
        setThreadLocateRequest({
          thread: entry.thread,
          message: origin,
          seq: ++threadLocateSerial,
        });
      }
      queueMicrotask(() => {
        if (threadId() !== entry.thread) openThread(entry.thread!);
        else if (origin === null) focusChatControl()?.focus({ preventScroll: true });
      });
      return;
    }
    queueMicrotask(() => {
      focusChatControl()?.focus({ preventScroll: true });
    });
  }
  const coding = createCodingState({
    items: () => processList.items(),
    options: codingOptions,
    hostScope: hostCodingScope,
    fallbackLabel: (entry) => {
      if (!ports.team.group()) return t("chat.coding.backToChat");
      return threadId() !== null || (entry?.thread ?? null) !== null
        ? t("chat.coding.backToThread")
        : t("chat.coding.backToGroup");
    },
    hasMessage: codingOriginLoaded,
    onReturnMessage: returnToChatMessage,
    onReturnContainer: returnToChatContainer,
  });
  const codingAvailable = () => coding.hostDirectory().entries.length > 0;
  const codingRunningCount = () => coding.hostDirectory().active.length;
  const codingThread = (threadId: string) => {
    const entries = coding.hostDirectory().byThread.get(threadId) ?? [];
    if (entries.length === 0) return null;
    const running = entries.filter((entry) => entry.status === "running");
    return {
      running: running.length,
      bot: (running[0] ?? entries[0])?.bot ?? null,
    };
  };
  const botPicture = (botId: string): BotPicture | null =>
    ports.team.bots()?.find((bot) => bot.id === botId)?.picture ?? null;
  const codingActionForMessage = (message: Message) => {
    const directory = coding.hostDirectory();
    if (ports.team.group()) {
      const threadEntries = directory.byThread.get(message.id) ?? [];
      if (threadEntries.length > 0) {
        const scope: CodingScope = { chat: ports.session.conversationId(), thread: message.id };
        const title = codingOptions().topicTitle?.(message.id) ?? t("chat.coding.groupFallback");
        return codingMessageAction(threadEntries, title, () =>
          coding.openEntries(threadEntries, scope),
        );
      }
    }
    const hits = directory.byOrigin.get(message.id) ?? [];
    if (hits.length === 0) return null;
    const scope: CodingScope = { chat: ports.session.conversationId(), originMessage: message.id };
    const title =
      codingOptions().messagePreview?.(message.id) ??
      (hits.length === 1
        ? (hits[0]?.entry.title ?? t("chat.coding.entry"))
        : t("chat.coding.entry"));
    return codingMessageAction(
      hits.map((hit) => hit.entry),
      title,
      () => coding.openMessageHits(hits, scope),
    );
  };

  // The single Chat keeps its running-coding summary above the stream; a
  // Group folds the count into its options menu and each topic's live row.
  let codingBarEl: HTMLDivElement | undefined;
  let lastCodingBarHeight = 0;
  createEffect(
    () => !ports.team.group() && coding.hostDirectory().active.length > 0,
    (visible, previous) => {
      if (visible) {
        queueMicrotask(() => {
          const height = codingBarEl?.offsetHeight ?? 0;
          if (height > 0) lastCodingBarHeight = height;
          if (previous !== false || height <= 0) return;
          const stream = chatSection?.querySelector<HTMLElement>(".chat__stream");
          if (stream && stream.scrollTop > 0) stream.scrollTop += height;
        });
        return;
      }
      if (previous !== true || lastCodingBarHeight <= 0) return;
      const height = lastCodingBarHeight;
      lastCodingBarHeight = 0;
      const stream = chatSection?.querySelector<HTMLElement>(".chat__stream");
      if (stream && stream.scrollTop > 0) {
        stream.scrollTop = Math.max(0, stream.scrollTop - height);
      }
    },
  );

  const [composerComposing, setComposerComposing] = createSignal(false);
  createEffect(
    () => ports.session.conversationId(),
    () => {
      setComposerComposing(false);
    },
  );
  const latestBotMessageId = (): string | null => {
    for (let index = ports.session.messages().length - 1; index >= 0; index -= 1) {
      const message = ports.session.messages()[index];
      if (message?.author.kind === "bot") return message.id;
    }
    return null;
  };
  const vermilionMotion = createVermilionChatMotion(() => ({
    conversationId: ports.session.conversationId(),
    conversationLoaded: ports.session.conversationLoaded(),
    hasContent: timeline.hasContent(),
    emptyOnboarding: emptyOnboarding() !== null,
    isGroup: Boolean(ports.team.group()),
    botPictureEngine: ports.team.bot()?.picture?.engine ?? null,
    unavailable: unavailable(),
    retiring: ports.chrome.retiring() === true,
    draft: ports.session.draft(),
    composing: composerComposing(),
    submitting: ports.session.submitting(),
    busy: ports.session.busy(),
    stopping: ports.session.stopping(),
    stoppedRunId: ports.session.stopped()?.run ?? null,
    failed: status.failed(),
    questionWaiting: status.questionWaiting(),
    quietWait:
      status.approvalWaiting() || status.credentialWaiting() || status.controlRequest() !== null,
    latestBotMessageId: latestBotMessageId(),
  }));

  // Keep Thread-internal Runs and Runs owned by the open ThreadView out of the
  // Group main stream's live strip. A new top-level Group root Message still
  // shows its Run in the main stream while its Thread stays closed.
  const streamActivities = createMemo(() => {
    const all = ports.session.activities() ?? [];
    const group = ports.team.group();
    if (!group || all.length === 0) return all;
    const openThread = threadId();
    const runThread = new Map<string, string>();
    for (const summary of group.active_runs) {
      if (summary.thread_id) runThread.set(summary.run, summary.thread_id);
    }
    const rootRuns = new Set<string>();
    for (const message of ports.session.messages()) {
      if (message.thread_id && message.thread_id !== message.id) continue;
      if (message.run) rootRuns.add(message.run);
      for (const run of message.runs ?? []) rootRuns.add(run);
    }
    return all.filter((activity) => {
      const thread =
        activity.threadId ??
        runThread.get(activity.run) ??
        ports.session.runThreadOf?.(activity.run);
      if (!thread) return true;
      if (openThread !== null && thread === openThread) return false;
      return activity.rootRun === true || rootRuns.has(activity.run);
    });
  });

  // The signed-in User's L1 waits in this Conversation, and which of their
  // cards the main stream currently shows in full. A card in another Thread,
  // another Group view, or only partly in the viewport stays off-screen.
  const conversationWaiting = createMemo(() =>
    groupWaitingForMe(
      ports.team.group()?.id ?? ports.session.conversationId(),
      ports.workspace.attentionEntries() ?? [],
    ),
  );
  const waitCardIds = createMemo(() =>
    (conversationWaiting()?.entries ?? []).map((entry) => attentionId(entry)),
  );
  function waitingEntryForThread(thread: string): AttentionEntry | null {
    const group = ports.team.group();
    if (!group) return null;
    const waiting = threadWaitingByThread().get(thread);
    if (!waiting) return null;
    return (
      (conversationWaiting()?.entries ?? []).find(
        (entry) =>
          entry.kind === waiting.kind &&
          threadForEntry(entry, group, ports.session.messages(), summaries()) === thread,
      ) ?? null
    );
  }
  const visibleWaitCards = createWaitCardVisibility({
    container: () =>
      chatSection?.querySelector<HTMLElement>(".chat__conversation .chat__stream") ?? undefined,
    ids: waitCardIds,
    active: () =>
      ports.chrome.retiring() !== true && (!ports.team.group() || groupView() === "stream"),
    revision: () =>
      `${ports.session.messages().length}|${ports.session.groupApprovals()?.length ?? 0}|${ports.session.approvals().length}|${Object.keys(ports.session.questions()).length}|${ports.session.credentials().length}|${groupView()}|${threadId() ?? ""}|${status.waiting().length}|${status.controlRequest()?.run ?? ""}|${ports.session.conversationLoaded() ? 1 : 0}`,
  });
  const offscreenWaiting = createMemo(() => {
    const waiting = conversationWaiting();
    if (!waiting) return [];
    const visible = visibleWaitCards();
    return waiting.entries.filter((entry) => !visible.has(attentionId(entry)));
  });
  const headerWaitJump = createMemo<WaitJumpSummary | null>(() => {
    const waiting = conversationWaiting();
    if (!waiting) return null;
    const offscreen = offscreenWaiting();
    if (offscreen.length === 0) return null;
    return {
      total: waiting.count,
      offscreen: offscreen.length,
      kind: offscreen[0]?.kind ?? waiting.primaryKind,
    };
  });
  const waitBarEntries = createMemo(() =>
    ports.team.group() && groupPhone() ? offscreenWaiting() : [],
  );
  const unreadBarList = createMemo(() =>
    waitBarEntries().length > 0 ? [] : offscreenUnreadThreads(),
  );
  let waitFocusToken = 0;
  onCleanup(() => {
    waitFocusToken++;
  });
  function waitCardElement(id: string): HTMLElement | null {
    const root = chatSection;
    if (!root) return null;
    for (const element of root.querySelectorAll<HTMLElement>("[data-wait-card]")) {
      if (element.dataset.waitCard === id && element.isConnected) return element;
    }
    return null;
  }
  function focusWaitCardNow(id: string): boolean {
    const card = waitCardElement(id);
    if (!card) return false;
    const reduce =
      typeof window.matchMedia === "function" &&
      window.matchMedia("(prefers-reduced-motion: reduce)").matches;
    if (typeof card.scrollIntoView === "function") {
      card.scrollIntoView({
        block: "center",
        inline: "nearest",
        behavior: reduce ? "auto" : "smooth",
      });
    }
    card.focus({ preventScroll: true });
    return true;
  }
  function focusWaitCardWhenMounted(id: string, remaining = 80) {
    const token = waitFocusToken;
    const tryFocus = (left: number) => {
      if (token !== waitFocusToken || ports.chrome.retiring() === true) return;
      if (focusWaitCardNow(id)) return;
      if (left <= 0) return;
      window.setTimeout(() => tryFocus(left - 1), 25);
    };
    tryFocus(remaining);
  }
  // The Thread a jump target actually lives in. A Question or Approval on a
  // root Message is drawn in the main stream even though the root id also
  // names its Thread; only replies and Thread-anchored Cards open a Thread.
  function jumpThreadOf(entry: AttentionEntry, group: Group): string | null {
    if (entry.kind === "question") {
      const mapped = threadForEntry(entry, group, ports.session.messages(), summaries());
      if (mapped !== entry.question.message) return mapped;
      const message = ports.session.messages().find((known) => known.id === entry.question.message);
      return message?.thread_id && message.thread_id !== message.id ? message.thread_id : null;
    }
    return threadForEntry(entry, group, ports.session.messages(), summaries());
  }
  function jumpToWaiting(entry?: AttentionEntry) {
    const target = entry ?? offscreenWaiting()[0] ?? conversationWaiting()?.entries[0];
    if (!target) return;
    const id = attentionId(target);
    if (!ports.team.group()) {
      if (target.kind === "approval") {
        const index = status
          .waiting()
          .findIndex((card) => card.approval === target.approval.approval);
        if (index !== -1) timeline.show(index);
      }
      focusWaitCardWhenMounted(id);
      return;
    }
    const thread = jumpThreadOf(target, ports.team.group()!);
    if (groupView() !== "stream") chooseGroupView("stream");
    if (thread !== null) {
      if (threadId() !== thread) openThread(thread);
      setThreadWaitFocus({
        thread,
        id,
        kind: target.kind,
        seq: ++threadWaitFocusSerial,
      });
    } else if (threadId() !== null && compactThread()) {
      closeThread(false);
    }
    if (thread === null && target.kind === "approval") {
      const index = status
        .waiting()
        .findIndex((card) => card.approval === target.approval.approval);
      if (index !== -1) timeline.show(index);
    }
    focusWaitCardWhenMounted(id);
  }

  // A Group row, notification, or attention-list jump names one L1 entry.
  // A Thread entry opens its Thread first (and lets ThreadView reveal the
  // approval stack); a main-stream entry switches the Group back to its stream.
  createEffect(
    () => {
      const focus = ports.session.focus();
      if (!focus || !ports.team.group() || ports.chrome.retiring() === true) return null;
      return focus;
    },
    (focus) => {
      if (!focus) return;
      untrack(() => {
        const group = ports.team.group();
        if (!group) return;
        const entry = (conversationWaiting()?.entries ?? []).find(
          (candidate) => attentionId(candidate) === focus,
        );
        if (!entry) {
          focusWaitCardWhenMounted(focus);
          ports.session.onFocused();
          return;
        }
        const thread = jumpThreadOf(entry, group);
        if (groupView() !== "stream") chooseGroupView("stream");
        if (thread !== null) {
          if (threadId() !== thread) {
            openThread(thread, false, false, { history: "replace" });
          }
          setThreadWaitFocus({
            thread,
            id: focus,
            kind: entry.kind,
            seq: ++threadWaitFocusSerial,
          });
        }
      });
    },
  );

  const streamContent = () => (
    <>
      <Show when={!unavailable()}>
        <ChatScreen
          account={ports.workspace.account()}
          computer={ports.session.computer()}
          localComputerId={ports.session.localComputerId()}
          screenOpen={ports.chrome.screenOpen()}
          onScreenPhaseChange={ports.chrome.onScreenPhaseChange}
          bot={ports.team.bot()}
          status={ports.session.status()}
          computerCapability={ports.workspace.computerCapability()}
          onScreenToggle={ports.chrome.onScreenToggle}
          claim={ports.session.claim()}
          onClaimed={ports.session.onClaimed}
          mobile={ports.chrome.mobile()}
          conversationId={ports.session.conversationId()}
          retiring={ports.chrome.retiring()}
          vaultEntries={ports.session.vaultEntries()}
          activity={ports.session.activity()}
          activities={ports.session.activities()}
          files={ports.session.files()}
          commands={ports.workspace.commands}
        />
      </Show>
      <Show
        when={ports.team.group() && (waitBarEntries().length > 0 || unreadBarList().length > 0)}
      >
        <Show
          when={waitBarEntries().length > 0}
          fallback={
            <div class="chat__offscreen-threads" data-offscreen-unread-threads="true">
              {(() => {
                const list = () => unreadBarList();
                const single = () => (list().length === 1 ? list()[0] : null);
                const label = () => {
                  const only = single();
                  if (only) {
                    const raw = only.root_preview || only.latest_preview;
                    const account = ports.workspace.account();
                    const copy = localizedFailureCopy(
                      raw,
                      undefined,
                      locale(),
                      account.role === "owner" || account.role === "admin",
                    );
                    const preview = plainPreview(copy === null ? raw : t(copy.key, copy.params));
                    return t("group.threads.offscreen.one", { preview });
                  }
                  return t("group.threads.offscreen.other", { count: list().length });
                };
                return (
                  <button
                    type="button"
                    class="chat__offscreen-threads-btn"
                    onClick={() => {
                      const only = single();
                      if (only) openThread(only.thread);
                      else chooseGroupView("threads");
                    }}
                  >
                    <span
                      class={`chat__offscreen-threads-dot${offscreenHasWaiting() ? " chat__offscreen-threads-dot--waiting" : ""}`}
                      aria-hidden="true"
                    />
                    <span class="chat__offscreen-threads-text">{label()}</span>
                    <span class="chat__offscreen-threads-action">
                      {t("group.threads.offscreen.open")}
                    </span>
                  </button>
                );
              })()}
            </div>
          }
        >
          {(() => {
            const entries = () => waitBarEntries();
            const summary = (): WaitJumpSummary => ({
              total: conversationWaiting()?.count ?? entries().length,
              offscreen: entries().length,
              kind: entries()[0]?.kind ?? "approval",
            });
            return (
              <div class="chat__offscreen-threads wait-slot" data-offscreen-wait="true">
                <WaitJumpButton
                  summary={summary()}
                  bar
                  onJump={() => jumpToWaiting(entries()[0])}
                />
              </div>
            );
          })()}
        </Show>
      </Show>
      <MessageTimeline
        timeline={timeline}
        identity={identity}
        status={status}
        view={timelineView}
        actions={timelineActions}
        inlineReturns={!ports.chrome.mobile()}
      />
      <Show when={ports.chrome.digest()}>
        {(digest) => (
          <DigestCard
            digest={digest()}
            onToggle={() => ports.chrome.onDigestToggle?.()}
            onDismiss={() => ports.chrome.onDigestDismiss?.()}
            onOpenSheet={() => ports.chrome.onDigestOpenSheet?.()}
            onOpenPage={showPage}
          />
        )}
      </Show>
    </>
  );

  // Threads is a first-class Group view, not another sheet. From Members this
  // closes that one history step without pushing a replacement, so mobile Back
  // never meets a duplicate closer or an extra history entry.
  function openThreadsFromMembers() {
    chooseGroupView("threads");
    closeMembers();
  }

  function backToGroupComposer() {
    closeThread(false);
    queueMicrotask(() => composer.focus());
  }

  // Resize the two panes through the browser's View Transition when it is
  // available. The transition names live only on this Chat while the layout
  // changes, so a second mounted Chat cannot collide with them. Reduced motion
  // keeps the immediate switch.
  function toggleThreadWide() {
    const next = !threadWide();
    const reduce =
      typeof window.matchMedia === "function" &&
      window.matchMedia("(prefers-reduced-motion: reduce)").matches;
    const chat = chatSection;
    const animate =
      typeof document.startViewTransition === "function" && !reduce && !compactThread() && chat;
    if (!animate) {
      setThreadWide(next);
      return;
    }
    chat.classList.add("chat--layout-transition");
    const transition = document.startViewTransition(async () => {
      setThreadWide(next);
      await Promise.resolve();
    });
    transition.finished.finally(() => chat.classList.remove("chat--layout-transition"));
  }

  const activeTaskCount = createMemo(() => {
    if (!ports.team.group()) return 0;
    return tasks().filter((task) => task.state !== "canceled").length;
  });
  const hasArchivedTasks = createMemo(() => {
    const group = ports.team.group();
    return group?.has_archived_tasks === true || archivedTasks().length > 0;
  });
  const hasAnyTasks = createMemo(() => activeTaskCount() > 0 || hasArchivedTasks());
  function refreshGroupTasks(group: string) {
    void loadTasks(group);
    void loadThreads(group);
    if (archivedTasksLoaded()) void loadArchivedTasks(group, true);
    if (archivedThreadsLoaded()) void loadArchivedThreads(group, true);
  }
  const hasGroupThreads = createMemo(() => {
    if (!ports.team.group()) return false;
    return summaries().length > 0 || streamMessages().length > 0;
  });
  const hasWaitingGroupThread = createMemo(() => {
    if (!ports.team.group()) return false;
    return threadWaitingByThread().size > 0;
  });
  const groupSwitchShown = () =>
    showGroupViewSwitch({
      hasThreads: hasGroupThreads(),
      hasTasks: hasAnyTasks(),
      groupView: groupView(),
    });
  const mobileGroupViewItems = () =>
    groupViewItems({
      hasTasks: hasAnyTasks(),
      groupView: groupView(),
      hasWaitingThread: hasWaitingGroupThread(),
      unreadThreadCount: unreadThreadList().length,
    });

  let chatDisposed = false;
  onCleanup(() => {
    chatDisposed = true;
  });

  let quickPromotingRoot: string | null = null;
  async function quickPromoteGroupRoot(root: Message, threadMessages?: readonly Message[]) {
    const group = ports.team.group();
    if (!group || group.archived === true || !canPostGroup(group, ports.workspace.account()))
      return;
    if (quickPromotingRoot === root.id) return;
    quickPromotingRoot = root.id;
    const groupId = group.id;
    setTasksError(null);
    try {
      const inferred = inferThreadTaskTitle(root, threadMessages, t("task.fromAttachment"));
      const groupBots = assignableBots(group, ports.team.bots() ?? []);
      const soleAssignee = groupBots.length === 1 ? (groupBots[0]?.id ?? null) : null;
      await ports.workspace.commands.command("task_promote", {
        message: root.id,
        state: "in_progress",
        ...(inferred !== "" ? { title: inferred } : {}),
        assignee: soleAssignee,
        tags: [],
        needs: [],
      });
      if (chatDisposed || ports.team.group()?.id !== groupId) return;
      refreshGroupTasks(groupId);
      if (threadId() !== root.id) openThread(root.id);
    } catch (reason) {
      if (!chatDisposed && ports.team.group()?.id === groupId) setTasksError(messageFor(reason));
    } finally {
      if (quickPromotingRoot === root.id) quickPromotingRoot = null;
    }
  }

  const settingReadyTasks = new Set<string>();

  async function setGroupTaskReady(task: TaskView) {
    const group = ports.team.group();
    if (!group || group.archived === true || settingReadyTasks.has(task.task)) return;
    const plan = planPlainGroupReady(group, task, ports.team.bots() ?? []);
    if (plan.kind === "no_assignee") {
      setTasksError(t("task.create.noAssignee"));
      return;
    }
    if (plan.kind === "pick_assignee") {
      setTasksError(null);
      setTaskForm({ mode: "edit", task, thenSetReady: true });
      return;
    }
    const groupId = group.id;
    let updatedAssignee = false;
    settingReadyTasks.add(task.task);
    setTasksError(null);
    try {
      if (plan.kind === "assign_sole") {
        await ports.workspace.commands.command("task_update", {
          task: task.task,
          assignee: plan.botId,
        });
        updatedAssignee = true;
      }
      await ports.workspace.commands.command("task_set_state", { task: task.task, state: "ready" });
      if (chatDisposed || ports.team.group()?.id !== groupId) return;
      refreshGroupTasks(groupId);
    } catch (reason) {
      if (!chatDisposed && ports.team.group()?.id === groupId) {
        if (updatedAssignee) void loadTasks(groupId);
        setTasksError(messageFor(reason));
      }
    } finally {
      settingReadyTasks.delete(task.task);
    }
  }

  function saveTask(result: TaskFormResult) {
    setTaskForm(null);
    if (result.board) {
      ports.team.onOpenBoardTask?.(result.board, result.task);
      return;
    }
    if (result.group && !ports.team.group()) {
      void ports.actions.onOpenTaskRef?.({
        task: result.task,
        group: result.group,
        thread: result.message,
        title: "",
        state: "draft",
      });
      return;
    }
    const group = ports.team.group();
    if (group) {
      refreshGroupTasks(group.id);
    }
    if (result.message !== "") openThread(result.message);
  }

  const {
    bannerError,
    canReloadFromBanner,
    localLinkConnected,
    localLinkConnecting,
    offlineBannerText,
    reconnectLocalComputer,
    reconnectingLocal,
    reloadAppFailed,
    reloadFromBanner,
    reloadingApp,
    showReconnectBanner,
  } = useLocalComputerBanner(ports, composerOwnsError);

  // One top slot owns the Chat's status banners. Local Computer offline wins,
  // then a connection problem (whose notice lives in the shell), then a
  // refresh/read error, then cold-load failure in the stream (top cleared),
  // and only then the Deployment credit banner.
  const localComputerNotice = () => showReconnectBanner() && !localLinkConnected();
  const connectionProblem = () => !connectionAvailable();
  const coldLoadFailed = () =>
    (ports.session.conversationLoadState?.() ??
      (ports.session.conversationLoaded() ? "ready" : "loading")) === "failed";
  const conversationReady = () =>
    (ports.session.conversationLoadState?.() ??
      (ports.session.conversationLoaded() ? "ready" : "loading")) === "ready";
  const refreshFailedVisible = () =>
    !localComputerNotice() &&
    !connectionProblem() &&
    !coldLoadFailed() &&
    conversationReady() &&
    ports.session.conversationRefreshFailed?.() === true;
  const refreshRetrying = () =>
    ports.session.conversationRefreshRetrying?.() ??
    ports.session.conversationRevalidating?.() === true;
  const errorBannerVisible = () =>
    !localComputerNotice() &&
    !connectionProblem() &&
    !coldLoadFailed() &&
    !refreshFailedVisible() &&
    Boolean(
      bannerError() ||
        ports.workspace.readFailed() ||
        groupNotifications.errorText() ||
        exportError() ||
        tasksError(),
    );
  const quotaBannerVisible = () =>
    !localComputerNotice() &&
    !connectionProblem() &&
    !coldLoadFailed() &&
    !refreshFailedVisible() &&
    !errorBannerVisible() &&
    visibleQuotaBanner() !== null;

  // Report docking intent without gating on chatNarrow() so a competing shell
  // sidebar (Group Subagents) yields first and lets ResizeObserver measure the
  // full Chat width on 1280px–1475px viewports.
  createEffect(
    () =>
      !ports.chrome.mobile() &&
      (openedThread() !== null || (openPage() !== null && pageDockWide() && !canvasOpen())),
    (docked) => {
      ports.chrome.onDockedPaneChange?.(docked);
    },
  );

  // The stream's view port as one stable object of getters, so reading one
  // field never evaluates the others.
  const timelineView: MessageTimelineView = {
    get emptyOnboarding() {
      return emptyOnboarding();
    },
    get emptyAvatarCue() {
      return vermilionMotion.emptyCue();
    },
    get fold() {
      return foldController;
    },
    get playback() {
      return audioPlayback;
    },
    get messageInteraction() {
      return dmInteraction;
    },
    get deploymentCredit() {
      return quotaStatus()?.deployment_credit ?? null;
    },
    get connectionAvailable() {
      return connectionAvailable();
    },
    get hasDeploymentModels() {
      return hasDeploymentModels();
    },
    get deploymentModelBlocked() {
      return activeDeploymentModelBlocked();
    },
    get quotaBannerShown() {
      return visibleQuotaBanner()?.key.startsWith("credit-") ?? false;
    },
    get billingSupportUrl() {
      return quotaStatus()?.deployment_credit?.billing_support_url ?? null;
    },
    get modelReadiness() {
      return modelReadiness();
    },
    get modelsLoaded() {
      return modelsLoaded();
    },
    get holdHintBlocked() {
      return modelBlockedPlaceholder() !== undefined;
    },
    get voiceActive() {
      return voiceActive();
    },
    get composerStop() {
      return composerStop() && !unavailable();
    },
    get justConnected() {
      return justConnected();
    },
    get activeThread() {
      return threadId();
    },
    get waitingThreadIds() {
      return waitingThreadIds();
    },
    get unreadAfterSeq() {
      return ports.session.openReadSeq() ?? null;
    },
    get privateOwnBot() {
      return privateOwnBot();
    },
    get allowPersonalProviders() {
      return allowPersonalProviders() === true;
    },
    get personalModelDisabled() {
      return personalModelDisabled();
    },
    get canSwitchModel() {
      return canSwitchModel();
    },
    get threadSummaries() {
      return summaries();
    },
    get tasks() {
      return tasks();
    },
    get titles() {
      return taskTitles();
    },
    get waitingByThread() {
      return threadWaitingByThread();
    },
    get taskStatusOf() {
      return taskStatusForMessage;
    },
    get canOpenWaitInPlace() {
      return canOpenWaitInPlace;
    },
    get canTrackFromChat() {
      return hasTrackTargetsFromChat();
    },
    get hideReply() {
      return ports.team.group()?.archived === true;
    },
    get codingAction() {
      return codingActionForMessage;
    },
    get codingThread() {
      return codingThread;
    },
    get activities() {
      return ports.team.group() ? streamActivities() : ports.session.activities();
    },
    get onWorkRowDismissed() {
      return () => composer.focus();
    },
    get a5Phone() {
      return ports.chrome.mobile() === true && phoneLayout() && !ports.team.group();
    },
    get workProgressUpdates() {
      return progressUpdates;
    },
    get onOpenWorkProgress() {
      return progressSummary() !== null ? openWorkProgress : undefined;
    },
  };

  // The stream's action port as one stable object so reading an unrelated
  // callback never re-allocates or subscribes to group/availability signals.
  const timelineActions: MessageTimelineActions = {
    onSend: sendFromView,
    onOpenPage: showPage,
    onSuggest: (text) => {
      composer.edit(text);
      composer.focus();
    },
    onPrompt: composer.appendPrompt,
    get onQuoteSelection() {
      return !ports.team.group() && !unavailable() && ports.session.onQuote
        ? composer.quoteSelection
        : undefined;
    },
    onReply: (message) => {
      if (ports.team.group()) openThread(message.thread_id ?? message.id, true);
      else composer.replyTo(message);
    },
    onOpenThread: (thread, focus, waitFocus) => {
      if (!waitFocus) {
        openThread(thread, focus);
        return;
      }
      if (threadId() !== thread) openThread(thread);
      setThreadWaitFocus({
        thread,
        id: waitFocus.id,
        kind: waitFocus.kind,
        seq: ++threadWaitFocusSerial,
      });
    },
    onPromoteTask: (root) => {
      if (ports.team.group()) void quickPromoteGroupRoot(root);
      else setTaskForm({ mode: "create-from-chat", root });
    },
    onEditTask: (task, options) =>
      setTaskForm({
        mode: "edit",
        task,
        ...(options?.thenSetReady ? { thenSetReady: true } : {}),
      }),
    onTaskChanged: () => {
      const group = ports.team.group();
      if (group) {
        refreshGroupTasks(group.id);
      }
    },
  };

  return (
    <ChatViewProvider value={ports}>
      <section
        ref={chatSection}
        style={
          workspacePane.cssWidth()
            ? { "--workspace-pane-width": workspacePane.cssWidth() }
            : undefined
        }
        class={`chat${ports.team.group() ? " chat--group" : " chat--single"}${
          firstRunWelcome() ? " chat--welcome" : ""
        }${
          threadId() !== null ? " chat--thread" : ""
        }${threadId() !== null && compactThread() ? " chat--thread-compact" : ""}${
          threadId() !== null && threadWide() && !compactThread() ? " chat--thread-wide" : ""
        }${pageDocked() ? " chat--page" : ""}${
          workspacePane.willClose() ? " chat--pane-closing" : ""
        }`}
        aria-label={
          ports.team.group()
            ? t("group.aria", { name: status.title() })
            : t("chat.aria", { name: status.title() })
        }
      >
        <div
          class="chat__conversation"
          ref={setConversationEl}
          inert={threadId() !== null && threadWide() && !compactThread()}
          aria-hidden={threadId() !== null && threadWide() && !compactThread() ? "true" : undefined}
        >
          <ChatHeader
            status={status}
            headerAvatarCue={vermilionMotion.headerCue()}
            processList={processList}
            codingAvailable={codingAvailable()}
            codingRunning={codingRunningCount()}
            onOpenCoding={() => coding.openHostDirectory()}
            groupNotifications={groupNotifications}
            groupView={groupView()}
            onGroupView={chooseGroupView}
            viewFilter={
              !groupPhone() ? (
                groupView() === "board" ? (
                  boardFilterAvailable() ? (
                    boardFilterButton()
                  ) : undefined
                ) : groupView() === "threads" ? (
                  <GroupFilterMount
                    head
                    setMount={(element) => setGroupFilterMount(element)}
                    clearMount={clearGroupFilterMount}
                  />
                ) : undefined
              ) : undefined
            }
            taskCount={hasAnyTasks() ? Math.max(activeTaskCount(), 1) : 0}
            hasThreads={hasGroupThreads()}
            unreadThreadCount={unreadThreadList().length}
            hasWaitingThread={hasWaitingGroupThread()}
            canvasOpen={canvasOpen()}
            onCanvasToggle={openCanvas}
            onRestoreGroup={ports.team.onRestoreGroup ? restoreArchivedGroup : undefined}
            waitJump={headerWaitJump()}
            onJumpToWait={() => jumpToWaiting()}
            audioPlayback={audioPlayback}
            firstRunWelcome={firstRunWelcome()}
            narrowColumn={chatNarrow()}
            onOpenMembers={openMembers}
            onGroupAction={openGroupAction}
            onExportGroup={ports.team.group() ? () => void exportActiveGroup() : undefined}
            exportBusy={exportBusy()}
            messageInteraction={dmInteraction}
          />
          {/* Native Copy ends selection in the same tick. Keep the live node
              mounted before and after that change, even without a receipt. */}
          <span
            class="sr-only"
            role={
              !ports.team.group() || dmInteraction.selection.announcement() ? "status" : undefined
            }
            aria-live="polite"
          >
            {dmInteraction.selection.announcement()}
          </span>
          <Show when={dmInteraction.receipt() || dmInteraction.selection.receipt()}>
            {(text) => (
              // The visible receipt is the visual half of one announcement: the
              // selection bar or MessageActionStatus carries the sole live text.
              <div
                class="chat__receipt"
                aria-hidden="true"
                data-chat-receipt="true"
                ref={(element) => {
                  receiptEl = element;
                }}
              >
                {text()}
              </div>
            )}
          </Show>
          <Show when={ports.team.group() && groupPhone() && groupSwitchShown()}>
            <div class="chat__group-views" data-group-views="true">
              <SegmentedControl<GroupMainView>
                class="chat__group-views-switch segmented--group"
                label={t("group.view.switch")}
                value={groupView()}
                items={mobileGroupViewItems()}
                onChange={(next) => chooseGroupView(next)}
              />
              <Show
                when={groupView() === "board"}
                fallback={
                  <GroupFilterMount
                    setMount={(element) => setGroupFilterMount(element)}
                    clearMount={clearGroupFilterMount}
                  />
                }
              >
                <div class="chat__group-views-actions" data-group-views-actions="true">
                  <Show when={boardFilterAvailable()}>{boardFilterButton()}</Show>
                </div>
              </Show>
            </div>
          </Show>
          <Show when={!ports.team.group() && coding.hostDirectory().active.length > 0}>
            <div
              class="chat__coding-bar"
              ref={(element) => {
                codingBarEl = element;
              }}
            >
              <CodingSummaryBar
                entries={coding.hostDirectory().active}
                onOpen={() => coding.openHostDirectory()}
                onOpenEntry={(entry) => coding.openHostEntry(entry)}
              />
            </div>
          </Show>

          <Show when={exportStatus()}>
            {(said) => (
              <Banner
                tone="info"
                role="status"
                class="banner--inchat"
                data-group-export-status
                onDismiss={() => setExportStatus(null)}
              >
                {said()}
              </Banner>
            )}
          </Show>

          <Show when={ports.team.group()?.archived === true}>
            <Banner
              tone="info"
              role="status"
              class="banner--inchat"
              action={
                <Show
                  when={
                    canManageGroup(ports.team.group(), ports.workspace.account()) &&
                    ports.team.onRestoreGroup
                  }
                >
                  <Button
                    size="sm"
                    variant="quiet"
                    disabled={restoringGroup()}
                    onClick={() => void restoreArchivedGroup()}
                  >
                    {t("group.archived.restore")}
                  </Button>
                </Show>
              }
            >
              {restoreGroupError() ?? t("group.archived.banner")}
            </Banner>
          </Show>
          <Show when={refreshFailedVisible()}>
            <Banner
              tone="warning"
              icon="info"
              role="status"
              ariaLive="polite"
              class="banner--inchat chat__refresh-failed"
              retryLabel={t("boot.retry")}
              retryDisabled={ports.session.conversationRevalidating()}
              retryLoading={refreshRetrying()}
              retryLoadingLabel={t("chat.loading")}
              onRetry={
                ports.session.onRetryConversationRefresh
                  ? () => void ports.session.onRetryConversationRefresh?.()
                  : undefined
              }
            >
              {t("chat.refreshFailed")}
            </Banner>
          </Show>
          <Show when={errorBannerVisible()}>
            <Banner
              tone="error"
              class="banner--inchat"
              onRetry={
                ports.workspace.readFailed()
                  ? ports.workspace.onRetryWorkspace
                  : canReloadFromBanner()
                    ? () => void reloadFromBanner()
                    : undefined
              }
              retryLabel={
                ports.workspace.readFailed()
                  ? t("boot.retry")
                  : canReloadFromBanner()
                    ? reloadingApp()
                      ? t("outdated.reloading")
                      : t("outdated.reload")
                    : undefined
              }
              retryDisabled={canReloadFromBanner() && reloadingApp()}
            >
              {canReloadFromBanner() && reloadAppFailed()
                ? t("outdated.failed")
                : (bannerError() ??
                  (ports.workspace.readFailed() ? t("roster.readFailed") : null) ??
                  groupNotifications.errorText() ??
                  exportError() ??
                  tasksError())}
            </Banner>
          </Show>

          <Show when={localComputerNotice()}>
            <Show
              when={localLinkConnecting()}
              fallback={
                <Banner
                  tone="warning"
                  role="status"
                  class="banner--inchat"
                  retryLabel={t("chat.computerReconnect")}
                  retryDisabled={reconnectingLocal()}
                  onRetry={() => void reconnectLocalComputer()}
                >
                  {offlineBannerText()}
                </Banner>
              }
            >
              <Banner tone="info" role="status" ariaLive="polite" class="banner--inchat">
                {t("chat.computerConnecting")}
              </Banner>
            </Show>
          </Show>

          <Show when={quotaBannerVisible() ? visibleQuotaBanner() : null}>
            {(banner) => (
              <Banner
                tone={banner().tone ?? "info"}
                icon="info"
                role="status"
                class="banner--inchat chat__quota-banner"
                onDismiss={() => setDismissedQuotaKey(banner().key)}
                dismissLabel={t("chat.quotaBanner.dismiss")}
                action={
                  <>
                    <Show when={banner().actionKind === "switch_model"}>
                      <Button variant="quiet" size="sm" onClick={switchUnavailableModel}>
                        <span class="chat__quota-action-label">
                          {t("chat.quotaBanner.switchModel")}
                        </span>
                      </Button>
                    </Show>
                    <Show when={banner().actionKind === "connect_provider"}>
                      <Button
                        variant="quiet"
                        size="sm"
                        onClick={() => ports.actions.onOpenModelsSettings?.()}
                      >
                        <span class="chat__quota-action-label">
                          {t("chat.quotaBanner.connectProvider")}
                        </span>
                      </Button>
                    </Show>
                    <Show when={banner().actionKind === "connect_personal"}>
                      <Button
                        variant="quiet"
                        size="sm"
                        onClick={() => ports.actions.onOpenPersonalModelsSettings?.()}
                      >
                        <span class="chat__quota-action-label">
                          {t("chat.quotaBanner.connectPersonal")}
                        </span>
                      </Button>
                    </Show>
                    <Show when={banner().billingUrl}>
                      {(url) => (
                        <Button variant="link" size="sm" href={url()}>
                          <span class="chat__quota-action-label">
                            {t("chat.quotaBanner.openBilling")}
                          </span>
                        </Button>
                      )}
                    </Show>
                    <Show when={banner().supportUrl}>
                      {(url) => <CreditSupportLink href={url()} label={banner().supportLabel} />}
                    </Show>
                  </>
                }
              >
                <span class="chat__quota-text">{quotaBannerText(banner().text)}</span>
              </Banner>
            )}
          </Show>

          <Show
            when={ports.team.group() && groupView() === "threads" ? ports.team.group() : null}
            fallback={
              <Show
                when={ports.team.group() && groupView() === "board" ? ports.team.group() : null}
                fallback={
                  <Show
                    when={ports.team.group()}
                    fallback={<div class="chat__view">{streamContent()}</div>}
                  >
                    <section
                      class="chat__view"
                      id={ports.chrome.retiring() ? undefined : "group-stream-panel"}
                      aria-label={t("group.view.region")}
                    >
                      {streamContent()}
                    </section>
                  </Show>
                }
              >
                {(group) => (
                  <section
                    class="chat__view chat__group-board"
                    id={ports.chrome.retiring() ? undefined : "group-board-panel"}
                    aria-label={t("group.view.boardRegion")}
                  >
                    <div class="chat__group-board-lanes">
                      <BoardTaskLanes
                        groupReading
                        containerKey={group().id}
                        tasks={tasks()}
                        archivedTasks={archivedTasks()}
                        archivedTasksLoaded={archivedTasksLoaded()}
                        archivedTasksLoading={archivedTasksLoading()}
                        archivedTasksError={archivedTasksError()}
                        onLoadArchived={(force) => loadArchivedTasks(group().id, force)}
                        onArchiveViewChange={setBoardArchiveVisible}
                        archiveReturnFallback={archiveReturnFallback}
                        onArchiveCompleted={async () => {
                          await ports.workspace.commands.command("task_archive_completed", {
                            chat: group().id,
                          });
                          refreshGroupTasks(group().id);
                        }}
                        onCreateTask={
                          canPostGroup(group(), ports.workspace.account())
                            ? () => setTaskForm({ mode: "create" })
                            : undefined
                        }
                        titles={taskTitles()}
                        bots={ports.team.bots() ?? []}
                        deletedBots={group().deleted_bots}
                        filter={boardFilter()}
                        requestEntries={groupBoardRequestEntries()}
                        dependentsByTask={groupBoardDependentsByTask()}
                        threadReplyCountOf={threadReplyCountOf}
                        threadUnreadOf={(task) =>
                          Boolean(
                            ports.session.unreadThreads()?.[task.thread] ??
                              ports.session.unreadThreads()?.[task.root_message],
                          )
                        }
                        activeDraftRunOf={(task) =>
                          group().active_runs.some(
                            (run) =>
                              run.thread_id === task.thread || run.thread_id === task.root_message,
                          )
                        }
                        liveOf={groupTaskLiveOf}
                        workPlanOf={(task) => {
                          const store = workPlans();
                          if (store?.hasSurface(task.group, task.thread)) {
                            return store.summaryOf(task.group, task.thread);
                          }
                          return task.work_plan_summary ?? null;
                        }}
                        onFilterChange={setBoardFilter}
                        onFilterCleared={() =>
                          queueMicrotask(() => {
                            if (boardFilterTrigger?.isConnected) boardFilterTrigger.focus();
                          })
                        }
                        onOpen={(task) => {
                          setRestoreThreadId(null);
                          const request = groupBoardRequestEntries()[task.task]?.[0];
                          if (request) {
                            setThreadWaitFocus({
                              thread: task.thread,
                              id: request.id,
                              kind: request.kind,
                              seq: ++threadWaitFocusSerial,
                            });
                          } else {
                            setThreadWaitFocus(null);
                          }
                          openThread(task.thread, false, true);
                        }}
                        restoreFocus={restoreTaskFocus()}
                        onFocusRestored={() => setRestoreThreadId(null)}
                        emptyTitle={t("group.reading.noTasks")}
                        filterInfo={
                          <Show when={taskFilterActive(boardFilter())}>
                            <div class="board-lanes__filterinfo" data-board-filter-info>
                              <button
                                type="button"
                                class="board-lanes__filterinfo-open"
                                aria-haspopup="dialog"
                                aria-expanded={boardFilterOpen() ? "true" : "false"}
                                onClick={() => setBoardFilterOpen(true)}
                              >
                                <span>{boardFilterSummary()}</span>
                                <Icon name="chevron-down" size="sm" />
                              </button>
                              <IconButton
                                icon="x"
                                size="lg"
                                label={t("task.filter.clear")}
                                onClick={() => {
                                  setBoardFilter(noTaskFilter());
                                  queueMicrotask(() => {
                                    if (boardFilterTrigger?.isConnected) {
                                      boardFilterTrigger.focus();
                                    }
                                  });
                                }}
                              />
                            </div>
                          </Show>
                        }
                        barActions={
                          <Show when={canPostGroup(group(), ports.workspace.account())}>
                            <button
                              type="button"
                              class="board-lanes__create"
                              onClick={() => setTaskForm({ mode: "create" })}
                            >
                              <span class="board-lanes__create-face">
                                <Icon name="plus" size="sm" />
                                {t("task.create")}
                              </span>
                            </button>
                          </Show>
                        }
                        account={ports.workspace.account()}
                        commands={ports.workspace.commands}
                        permissionsOf={(task) =>
                          taskPermissions({
                            kind: "group",
                            group: group(),
                            task,
                            account: ports.workspace.account(),
                            botOwner: taskBotOwner(task, ports.team.bots() ?? []),
                          })
                        }
                        onEdit={(task) => setTaskForm({ mode: "edit", task })}
                        onSetReady={(task) => setGroupTaskReady(task)}
                        onTaskChanged={() => {
                          refreshGroupTasks(group().id);
                        }}
                      />
                    </div>
                    <Show when={boardFilterOpen()}>
                      {(_open) => (
                        <GroupBoardFilter
                          filter={boardFilter()}
                          tasks={tasks()}
                          bots={ports.team.bots() ?? []}
                          deletedBots={group().deleted_bots}
                          notRunningCount={groupNotRunningCount()}
                          restoreFocus={() => boardFilterTrigger}
                          onApply={setBoardFilter}
                          onClose={() => setBoardFilterOpen(false)}
                        />
                      )}
                    </Show>
                  </section>
                )}
              </Show>
            }
          >
            {(group) => (
              <section
                class="chat__view"
                id={ports.chrome.retiring() ? undefined : "group-threads-panel"}
                aria-label={t("group.threads.region")}
              >
                <Loading fallback={null}>
                  <GroupThreads
                    group={group()}
                    users={ports.workspace.users()}
                    bots={ports.team.bots() ?? []}
                    threads={
                      threadDirectoryFilter() === "mine"
                        ? threadView().threads
                        : threadView().directoryThreads
                    }
                    tasks={tasks()}
                    archivedThreads={archivedThreads()}
                    archivedLoaded={archivedThreadsLoaded()}
                    archivedLoading={archivedThreadsLoading()}
                    archivedError={archivedThreadsError()}
                    archivedHasMore={archivedThreadsHasMore()}
                    archivedLoadingMore={archivedThreadsLoadingMore()}
                    onLoadArchivedMore={() => void loadMoreArchivedThreads(group().id)}
                    onLoadArchived={(force) => loadArchivedThreads(group().id, force)}
                    loaded={threadView().loaded}
                    loading={threadView().loading}
                    error={threadView().error}
                    onRetry={() => void loadThreads(group().id)}
                    hasMore={summariesHasMore()}
                    loadingMore={summariesLoadingMore()}
                    onLoadMore={() => void loadMoreThreads(group().id)}
                    onFilterChange={setThreadDirectoryFilter}
                    onOpen={(thread) => {
                      setRestoreThreadId(null);
                      const entry = waitingEntryForThread(thread);
                      if (entry) {
                        setThreadWaitFocus({
                          thread,
                          id: attentionId(entry),
                          kind: entry.kind,
                          seq: ++threadWaitFocusSerial,
                        });
                      } else {
                        setThreadWaitFocus(null);
                      }
                      openThread(thread);
                    }}
                    waitingByThread={threadWaitingByThread()}
                    summons={ports.workspace.attentionSummons?.()}
                    taskRequests={ports.workspace.attentionTaskRequests?.()}
                    codingThread={codingThread}
                    runningProcessesByThread={runningProcessesByThread()}
                    processesReady={processList.ready()}
                    connectionUncertain={ports.session.connectionUncertain?.() === true}
                    activeThreadId={threadId()}
                    restoreFocus={restoreThreadId()}
                    onFocusRestored={() => setRestoreThreadId(null)}
                    accountId={ports.workspace.account().id}
                    drafts={ports.session.threadDrafts()}
                    unreadThreads={ports.session.unreadThreads()}
                    onMarkAllRead={
                      ports.session.onMarkAllThreadsRead()
                        ? () => ports.session.onMarkAllThreadsRead()?.(group().id)
                        : undefined
                    }
                    filterMount={groupFilterMount()}
                  />
                </Loading>
              </section>
            )}
          </Show>

          <Show when={activeCopyFailure()}>
            {(failure) => (
              <div
                class="chat__copy-failure-banner"
                data-copy-failure-banner="true"
                data-copy-failure-message={failure().messageId}
                ref={(element) => {
                  copyFailureEl = element;
                  // The entry can mount after a discrete scroll made the inline
                  // Retry leave the readable stream; place it before paint so
                  // the first frame already clears the return row.
                  queueMicrotask(() => {
                    if (element.isConnected) placeFloatingNotice(element);
                  });
                }}
              >
                <Icon name="alert" size="sm" />
                <span class="chat__copy-failure-text">{t("chat.message.copyFailedDetail")}</span>
                <Button
                  variant="link"
                  size="sm"
                  class="chat__copy-failure-retry"
                  onClick={() => failure().retry()}
                >
                  {t("chat.message.retry")}
                </Button>
                <button
                  type="button"
                  class="chat__copy-failure-dismiss"
                  aria-label={t("chat.message.dismissCopyFailure")}
                  onClick={(event) => dismissCopyFailure(failure().messageId, event.detail === 0)}
                >
                  <Icon name="x" size="sm" />
                </button>
              </div>
            )}
          </Show>

          {/* Stream and Threads share the composer; Board owns its own surface
            and the Canvas is a modal document. */}
          <Show when={(groupView() === "stream" || groupView() === "threads") && !hideComposer()}>
            <Show
              when={unavailable()}
              fallback={
                <>
                  <div
                    ref={(element) => {
                      if (!ports.team.group()) setDockEl(element);
                    }}
                    class={
                      ports.team.group()
                        ? `chat__group-composer${
                            threadId() !== null ? " chat__group-composer--hidden" : ""
                          }`
                        : "dock"
                    }
                    data-chat-dock={ports.team.group() ? undefined : "true"}
                    inert={threadId() !== null && ports.team.group() !== null}
                  >
                    <Show when={mobileChrome()}>
                      <TimelineReturns timeline={timeline} mobile />
                    </Show>
                    <Show when={!ports.team.group() && ports.team.chat()}>
                      {(chat) => (
                        <DeferredWakeBar chatId={chat().id} commands={ports.workspace.commands} />
                      )}
                    </Show>
                    <Show when={!ports.team.group()}>
                      <UnlockHintBar
                        messages={ports.session.messages}
                        computers={ports.session.computers}
                        refusals={ports.session.desktopRefusals}
                        submitting={ports.session.submitting}
                        onContinue={(text) => {
                          if (ports.session.submitting()) return;
                          void sendFromView(text, []);
                        }}
                      />
                    </Show>
                    <Show when={dockProgress()}>
                      {(summary) => (
                        <WorkProgressDockBar
                          summary={summary()}
                          state={progressState()}
                          expanded={workProgressOpen()}
                          onOpen={(trigger) => openWorkProgress(trigger)}
                        />
                      )}
                    </Show>
                    <Composer
                      identity={identity}
                      status={status}
                      composer={composer}
                      submitting={ports.session.submitting()}
                      modelPicker={modelPicker}
                      onLocateQuote={timeline.locateQuote}
                      modelChoice={modelChoice}
                      modelBlockedPlaceholder={modelBlockedPlaceholder()}
                      placeholder={
                        groupView() === "threads" ? t("group.threads.newPlaceholder") : undefined
                      }
                      holdHint={
                        dmInteraction.hintVisible() ? t("chat.message.holdHint") : undefined
                      }
                      onHoldHintShown={dmInteraction.markHintShown}
                      onHoldHintDismiss={dmInteraction.dismissHint}
                      deploymentCredit={quotaStatus()?.deployment_credit ?? null}
                      defaultThinking={spaceDefault().thinking}
                      defaultThinkingPreference={spaceDefault().preference}
                      allowPersonalProviders={personalModelsAllowed()}
                      canAnswerAloud={canAnswerQuestionAloud()}
                      onJumpToWait={(kind) => timeline.jumpToWait(kind)}
                      canJumpToWait={(kind) => timeline.hasWaitTarget(kind)}
                      waitInView={(kind) => timeline.waitInView(kind)}
                      onVoiceActiveChange={(active) => setVoiceActive(active)}
                      onComposerStopChange={(active) => setComposerStop(active)}
                      onVoiceWaitChange={(kind) => setVoiceWaitKind(kind)}
                      onComposingChange={(active) => setComposerComposing(active)}
                      nextPrompt={nextPrompt}
                    />
                  </div>
                  <Show when={threadId() !== null && ports.team.group()}>
                    <div class="chat__composer-stub" id="group-composer-stub">
                      <Button
                        variant="ghost"
                        ariaLabel={
                          ports.session.draft().trim() !== ""
                            ? t(
                                groupView() === "threads"
                                  ? "group.composer.threadDraftAria"
                                  : "group.composer.groupDraftAria",
                              )
                            : t(
                                groupView() === "threads"
                                  ? "group.composer.threadStubAria"
                                  : "group.composer.groupAria",
                              )
                        }
                        onClick={backToGroupComposer}
                      >
                        <Icon name="edit" size="sm" />
                        <span>
                          {ports.session.draft().trim() !== ""
                            ? t(
                                groupView() === "threads"
                                  ? "group.composer.threadDraft"
                                  : "group.composer.groupDraft",
                              )
                            : t(
                                groupView() === "threads"
                                  ? "group.composer.threadStub"
                                  : "group.composer.writeGroup",
                              )}
                        </span>
                        <Show when={ports.session.draft().trim() !== ""}>
                          <span class="chat__composer-stub-preview">
                            {ports.session.draft().trim().split("\n")[0]}
                          </span>
                        </Show>
                        <Icon name="chevron-right" size="sm" />
                      </Button>
                    </div>
                  </Show>
                </>
              }
            >
              <p class="chat__unavailable" role="status">
                {t("chat.unavailable")}
              </p>
            </Show>
          </Show>
        </div>

        <Show when={openedThread() !== null && !compactThread() && threadWide()}>
          <ThreadPeekButton
            label={t("group.thread.besideAria")}
            tooltip={t("group.thread.beside")}
            onClick={toggleThreadWide}
          />
        </Show>

        <Show when={openedThread() !== null && !compactThread() && !threadWide()}>
          <SplitResizer
            edge="end"
            mode="seam"
            label={t("pane.thread")}
            hint={t("pane.hint")}
            controls="thread-pane"
            width={workspacePane.width}
            min={workspacePane.min}
            max={workspacePane.max}
            valueText={(width) => t("pane.width", { width })}
            onPreview={workspacePane.preview}
            onCommit={workspacePane.commit}
            onReset={workspacePane.reset}
            willClose={workspacePane.willClose}
            onClose={closeThread}
          />
        </Show>

        <Show when={openedThread()} keyed>
          {(thread) => (
            <Show when={ports.team.group()}>
              {(group) => (
                <Loading fallback={null}>
                  <ThreadView
                    group={group()}
                    thread={thread}
                    threadCache={ports.session.threadCache}
                    summaries={[...summaries(), ...archivedThreads()]}
                    tasks={[...tasks(), ...archivedTasks()]}
                    titles={taskTitles()}
                    onEditTask={(task, options) =>
                      setTaskForm({
                        mode: "edit",
                        task,
                        ...(options?.thenSetReady ? { thenSetReady: true } : {}),
                      })
                    }
                    onTaskChanged={() => {
                      const group = ports.team.group();
                      if (group) {
                        refreshGroupTasks(group.id);
                      }
                    }}
                    onClose={closeThread}
                    onBackToOrigin={backToOrigin}
                    onCloseToGroup={() => closeThreadToGroup(true)}
                    onGoToGroup={goToGroup}
                    onRefreshThreads={() => loadThreads(group().id)}
                    onComposerErrorOwned={setThreadOwnsError}
                    onOpenPage={showPage}
                    openedFromBoard={openedThreadFromBoard()}
                    onRestoreGroup={ports.team.onRestoreGroup ? restoreArchivedGroup : undefined}
                    restoringGroup={restoringGroup()}
                    restoreGroupError={restoreGroupError()}
                    focusRequest={threadFocusRequest()}
                    locateMessage={
                      threadLocateRequest()?.thread === thread ? threadLocateRequest() : null
                    }
                    onLocateMessageHandled={(seq) =>
                      setThreadLocateRequest((current) => (current?.seq === seq ? null : current))
                    }
                    focusWait={threadWaitFocus()?.thread === thread ? threadWaitFocus() : null}
                    onFocusWaitHandled={(seq) =>
                      setThreadWaitFocus((current) => (current?.seq === seq ? null : current))
                    }
                    threadComposerState={() => threadComposerSlot(thread)}
                    onThreadComposerPublish={(field, value, base, options) =>
                      publishThreadComposer(thread, field, value, base, options)
                    }
                    onThreadComposerRelease={releaseThreadComposerAttachments}
                    threadUploadSignal={() => threadUploadAbort.signal}
                    compact={compactThread()}
                    wide={threadWide() && !compactThread()}
                    onToggleWide={toggleThreadWide}
                  />
                </Loading>
              )}
            </Show>
          )}
        </Show>

        <ChatOverlays
          account={ports.workspace.account()}
          users={ports.workspace.users()}
          bots={ports.team.bots()}
          computers={ports.session.computers()}
          soloLocal={ports.workspace.soloLocal()}
          group={ports.team.group()}
          commands={ports.workspace.commands}
          onChangeMember={ports.team.onChangeMember}
          onChangeGrant={ports.team.onChangeGrant}
          onChangeSubscription={ports.team.onChangeSubscription}
          onOpenBotMemory={ports.team.onOpenBotMemory}
          onOpenBotModel={ports.team.onOpenBotModel}
          onGroupAction={ports.team.onGroupAction}
          groupMembersRequest={ports.team.groupMembersRequest()}
          onClearGroupMembersRequest={ports.team.onClearGroupMembersRequest}
          membersOpen={membersOpen()}
          groupAction={groupAction()}
          onOpenMembersRequest={openMembers}
          onOpenThreads={openThreadsFromMembers}
          onCloseMembers={closeMembers}
          onCloseGroupAction={closeGroupAction}
        />
        <CodingOverlays
          state={coding}
          commands={ports.workspace.commands}
          group={ports.team.group() != null}
          mobile={ports.chrome.mobile() === true}
          botPicture={botPicture}
          loading={processList.loading}
          failure={processList.failure}
          onRetry={processList.refresh}
          hasEarlier={processList.hasEarlier}
          loadingEarlier={processList.loadingEarlier}
          onLoadEarlier={processList.loadEarlier}
          onChanged={processList.refresh}
          fallbackFocus={focusChatControl}
        />
        <Show when={codingNote()}>
          {(text) => (
            <div class="chat__coding-note" role="status">
              {text()}
            </div>
          )}
        </Show>

        <Show when={taskForm()}>
          {(form) => {
            const current = () => form();
            const sheetMode = () => {
              const value = current().mode;
              return value === "create-from-chat" ? "create" : value;
            };
            const task = () => {
              const value = current();
              return value.mode === "edit" ? value.task : undefined;
            };
            const thenSetReady = () => {
              const value = current();
              return value.mode === "edit" ? value.thenSetReady : undefined;
            };
            const rootMessage = () => {
              const value = current();
              return value.mode === "create-from-chat" ? value.root : undefined;
            };
            const fromChat = () => current().mode === "create-from-chat";
            return (
              <Loading fallback={null}>
                <TaskFormSheet
                  mode={sheetMode()}
                  group={fromChat() ? undefined : (ports.team.group() ?? undefined)}
                  overview={fromChat()}
                  defaultState={current().mode === "edit" ? undefined : "draft"}
                  account={ports.workspace.account()}
                  groups={fromChat() ? ports.workspace.groups() : undefined}
                  boards={ports.workspace.boards()}
                  onCreateBoard={ports.team.onCreateBoard}
                  sourceChat={
                    fromChat() && !unavailable() ? ports.session.conversationId() : undefined
                  }
                  thenSetReady={thenSetReady()}
                  onPartialUpdate={() => {
                    const group = ports.team.group();
                    if (group) void loadTasks(group.id);
                  }}
                  task={task()}
                  rootMessage={rootMessage()}
                  tasks={tasks()}
                  titles={taskTitles()}
                  bots={ports.team.bots() ?? []}
                  commands={ports.workspace.commands}
                  onClose={() => setTaskForm(null)}
                  onSaved={saveTask}
                />
              </Loading>
            );
          }}
        </Show>

        {/* The Page viewer covers the Chat without unmounting it: closing returns
          to the same scroll, draft, and panels. On a wide viewport it stands
          beside the Chat instead, which keeps its keyboard, so the reader may
          keep writing while the Page refreshes from the record. */}
        <Show when={openPage() !== null && pageDocked()}>
          <SplitResizer
            edge="end"
            mode="seam"
            label={t("pane.page")}
            hint={t("pane.hint")}
            controls="page-viewer-pane"
            width={workspacePane.width}
            min={workspacePane.min}
            max={workspacePane.max}
            valueText={(width) => t("pane.width", { width })}
            onPreview={workspacePane.preview}
            onCommit={workspacePane.commit}
            onReset={workspacePane.reset}
            willClose={workspacePane.willClose}
            onClose={closePage}
          />
        </Show>

        <Show when={openPage()}>
          {(page) => (
            <Loading fallback={null}>
              <PageViewer
                page={page()}
                commands={ports.workspace.commands}
                account={ports.workspace.account()}
                users={ports.workspace.users()}
                groups={ports.workspace.groups() ?? []}
                boards={ports.workspace.boards() ?? []}
                soloLocal={ports.workspace.soloLocal()}
                publicPagesEnabled={ports.workspace.publicPagesEnabled()}
                pageEvents={ports.workspace.pageEvents()}
                docked={pageDocked()}
                switchPageInPlace
                keepOpenForNavigation={(entity) =>
                  entity.kind === "thread" ||
                  entity.kind === "board" ||
                  (entity.kind === "group" && entity.id !== ports.session.conversationId()) ||
                  (entity.kind === "bot" &&
                    !(ports.team.group() === null && entity.id === ports.team.bot()?.id))
                }
                onClose={closePage}
              />
            </Loading>
          )}
        </Show>

        {/* The Canvas stays mounted per Group once opened so an accidental close
          keeps the unsaved draft; while never opened it keeps its chunk unloaded. */}
        <Show when={ports.team.group() && canvasOpenedOnce() ? ports.team.group() : null}>
          {(group) => (
            <Loading fallback={null}>
              <GroupCanvas
                group={group()}
                account={ports.workspace.account()}
                users={ports.workspace.users()}
                bots={ports.team.bots() ?? []}
                commands={ports.workspace.commands}
                open={canvasOpen()}
                onClose={closeCanvas}
              />
            </Loading>
          )}
        </Show>
        <Show when={workProgressOpen() && progressSummary()}>
          {(summary) => (
            <WorkProgressPanel
              summary={summary()}
              entries={progressEntries()}
              state={progressState()}
              surface="chat"
              scopeTitle={progressScopeTitle()}
              boundTask={false}
              opener={() => workProgressTrigger}
              onOpenRun={
                progressRun() === null
                  ? undefined
                  : (trigger) => {
                      const run = progressRun();
                      if (run !== null && trigger) {
                        ports.actions.onOpenRun?.(run, trigger);
                      }
                    }
              }
              onClear={clearWorkProgress}
              onClose={() => setWorkProgressOpen(false)}
              onNeedPlan={() => void ensureWorkPlan()}
            />
          )}
        </Show>
      </section>
    </ChatViewProvider>
  );
}
