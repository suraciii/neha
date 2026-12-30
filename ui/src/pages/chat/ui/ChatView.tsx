import {
  createEffect,
  createMemo,
  createSignal,
  Loading,
  lazy,
  onCleanup,
  onSettled,
  Show,
  untrack,
} from "solid-js";
import { runFailure } from "@/pages/chat/model/runs";
import type {
  Bot,
  BotPicture,
  Computer,
  ComputerCapability,
  Message,
  Model,
  ProviderScope,
  QuotaStatusResult,
  TaskView,
  ThinkingLevel,
  ThreadSummary,
} from "@/shared/api";
import { computerComputeSupported } from "@/shared/api";
import { localSpacePage, spacePageBridge } from "@/shared/desktop";
import { t } from "@/shared/i18n";
import { registerClientUpdateGuard, resetAndReloadApp } from "@/shared/lib/browser";
import { cardSummary, createFoldController } from "@/shared/lib/chat";
import {
  type CodingEntry,
  type CodingScope,
  createProcessList,
  hostedWorkerState,
} from "@/shared/lib/computers";
import {
  assignableBots,
  canManageGroup,
  canPostBoard,
  canPostGroup,
  inferThreadTaskTitle,
  noTaskFilter,
  planPlainGroupReady,
  type TaskFilter,
  taskBotOwner,
  taskFilterActive,
  taskPermissions,
  taskRequestEntries,
} from "@/shared/lib/domain";
import {
  failureLooksLikeOfflineComputer,
  failureLooksLikeQueueExhausted,
  messageFor,
  offlineFailureBelongsToComputer,
  quotaFailureOf,
} from "@/shared/lib/errors";
import { plainPreview } from "@/shared/lib/format";
import {
  createAudioPlaybackController,
  createMediaQuery,
  createWorkspacePaneWidth,
} from "@/shared/lib/interaction";
import {
  type BotModelReadiness,
  botModelReadiness,
  botPersonalModelDisabled,
  deploymentCreditGateOf,
  isDeploymentModelBlocked,
  isFreeDeploymentModel,
  modelUsable,
  resolvedBotModel,
} from "@/shared/lib/models";
import { formatCredits, formatCreditsRemaining, formatMicroUsd } from "@/shared/lib/usage";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import CreditSupportLink from "@/shared/ui/CreditSupportLink";
import Icon from "@/shared/ui/Icon";
import SegmentedControl from "@/shared/ui/SegmentedControl";
import SplitResizer from "@/shared/ui/SplitResizer";
import { TooltipPopover, useTooltip } from "@/shared/ui/Tooltip";
import type { VoiceSessionWaitKind } from "@/shared/voice";
import { taskRefCardReference } from "@/widgets/answer-cards";
import { CodingSummaryBar } from "@/widgets/background-processes";
import PageViewer from "@/widgets/page-viewer";
import TaskFormSheet, { type TaskFormResult } from "@/widgets/task-form-sheet";
import { BoardTaskFilter, BoardTaskLanes, focusTaskFilterAfterClear } from "@/widgets/task-lanes";
import { isRequestClosed } from "../model/credentials";
import {
  clearGroupViewRequest,
  type GroupMainView,
  type GroupView,
  groupViewRequest,
  readGroupViewPreference,
  showGroupViewSwitch,
  writeGroupViewPreference,
} from "../model/groupView";
import { createNotificationMuteToggle } from "../model/notifications";
import { clearPageOpenRequest, PAGE_OPEN_REQUEST_TTL_MS, pageOpenRequest } from "../model/pageOpen";
import { waitingByThread } from "../model/threadWaiting";
import type { ModelPickerHandle } from "./BotModelPicker";
import ChatHeader from "./chat/ChatHeader";
import ChatOverlays from "./chat/ChatOverlays";
import ChatScreen from "./chat/ChatScreen";
import CodingOverlays from "./chat/CodingOverlays";
import Composer from "./chat/Composer";
import { codingDirectoryOptions, codingMessageAction, createCodingState } from "./chat/coding";
import { ChatViewProvider } from "./chat/context";
import DigestCard from "./chat/DigestCard";
import { groupViewItems } from "./chat/groupViewTabs";
import { createChatIdentity } from "./chat/identity";
import MessageTimeline from "./chat/MessageTimeline";
import type { ChatViewProps } from "./chat/props";
import { createChatStatus } from "./chat/status";
import { templateSuggestionsFrom } from "./chat/suggestions";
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
import { createMessageTimeline } from "./chat/useMessageTimeline";
import { createVermilionChatMotion } from "./chat/vermilionChatMotion";
import { exportConversation } from "./exportConversation";
import type { GroupAction } from "./GroupActionDialog";
import "./ChatView.css";

const GroupCanvas = lazy(() => import("./GroupCanvas"));
const GroupThreads = lazy(() => import("./GroupThreads"));
const ThreadView = lazy(() => import("./ThreadView"));

export type { ChatViewProps } from "./chat/props";

type ChatReader = { kind: "page"; page: string; thread?: string };

type ChatOverlay =
  | ChatReader
  | { kind: "members" }
  | { kind: "thread"; thread: string }
  | { kind: "group-action"; action: GroupAction }
  | { kind: "canvas" };

type TaskForm =
  | { mode: "create" }
  | { mode: "create-from-chat"; root: Message }
  | { mode: "edit"; task: TaskView; thenSetReady?: boolean };

function isReader(overlay: ChatOverlay | null): overlay is ChatReader {
  return overlay?.kind === "page";
}

function recordedOverlay(conversationId: string): ChatOverlay | null {
  const state = history.state as { chat?: unknown; nehaOverlay?: unknown } | null;
  if (state?.chat !== conversationId) return null;
  const value = state.nehaOverlay;
  if (value === null || typeof value !== "object") return null;
  const candidate = value as Record<string, unknown>;
  const scope =
    typeof candidate.thread === "string" && candidate.thread !== ""
      ? { thread: candidate.thread }
      : {};
  if (candidate.kind === "page" && typeof candidate.page === "string" && candidate.page !== "") {
    return { kind: "page", page: candidate.page, ...scope };
  }
  if (candidate.kind === "members") return { kind: "members" };
  if (candidate.kind === "canvas") return { kind: "canvas" };
  if (
    candidate.kind === "thread" &&
    typeof candidate.thread === "string" &&
    candidate.thread !== ""
  ) {
    return { kind: "thread", thread: candidate.thread };
  }
  if (
    candidate.kind === "group-action" &&
    (candidate.action === "leave" ||
      candidate.action === "delete" ||
      candidate.action === "archive")
  ) {
    return { kind: "group-action", action: candidate.action };
  }
  return null;
}

function sameOverlay(left: ChatOverlay | null, right: ChatOverlay | null): boolean {
  if (left === null || right === null) return left === right;
  if (left.kind !== right.kind) return false;
  if (left.kind === "page" && right.kind === "page") {
    return left.page === right.page && left.thread === right.thread;
  }
  if (left.kind === "thread" && right.kind === "thread") return left.thread === right.thread;
  if (left.kind === "group-action" && right.kind === "group-action") {
    return left.action === right.action;
  }
  return true;
}

// The desktop shell's view of this machine's own Local Computer while it
// starts or pairs. Normalized to the phase word the shell uses for a finished
// connection, so an older shell's "online" reads the same as "connected".
type LocalComputerLink = { phase: string; message: string | null };
const LOCAL_CONNECTING_PHASES = new Set(["starting", "connecting", "pairing"]);
const LOCAL_CONNECTED_PHASES = new Set(["connected", "online"]);

// The viewport from which a Page opens beside the Chat rather than over it.
// It is the shell's compact boundary: below it the roster takes a wider share
// and the conversation has no room for a second pane.
const PAGE_DOCK_MEDIA = "(min-width: 1080px)";

function linkMessage(value: unknown): string | null {
  return typeof value === "string" && value.trim() !== "" ? value.trim() : null;
}

function linkPhase(value: unknown): string | null {
  return typeof value === "string" && value !== "" ? value : null;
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
  const [groupView, setGroupView] = createSignal<GroupMainView>("stream");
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
  const [openedThreadFromBoard, setOpenedThreadFromBoard] = createSignal(false);
  const [chatRefTasks, setChatRefTasks] = createSignal<Record<string, TaskView>>({});
  let chatRefTaskGeneration = 0;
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
  let threadFocusSerial = 0;
  const [threadFocusRequest, setThreadFocusRequest] = createSignal(0);
  const [summaries, setSummaries] = createSignal<ThreadSummary[]>([]);
  const unreadThreadList = createMemo(() => Object.values(ports.session.unreadThreads() ?? {}));
  const waitingThreadIds = createMemo<ReadonlySet<string>>(() => {
    const ids = new Set<string>();
    const runThreads = new Map<string, string>();
    for (const run of ports.team.group()?.active_runs ?? []) {
      if (run.thread_id) runThreads.set(run.run, run.thread_id);
    }
    for (const summary of summaries()) {
      if (summary.status === "waiting") ids.add(summary.thread.id);
    }
    for (const approval of ports.session.groupApprovals() ?? []) {
      if (approval.decided == null && approval.expired !== true) {
        const thread =
          ("thread" in approval && approval.thread) ||
          ("run" in approval ? runThreads.get(approval.run) : undefined);
        if (thread) ids.add(thread);
      }
    }
    for (const request of ports.session.credentials() ?? []) {
      if (!isRequestClosed(request)) {
        const thread = request.thread || runThreads.get(request.run);
        if (thread) ids.add(thread);
      }
    }
    return ids;
  });
  // Waiting decisions from Questions, Approvals, and credential requests,
  // computed once and shared by the Stream rows and the Threads workbench.
  const threadWaitingByThread = createMemo(() =>
    waitingByThread({
      group: ports.team.group(),
      accountId: ports.workspace.account().id,
      messages: ports.session.messages(),
      questions: ports.session.questions(),
      groupApprovals: ports.session.groupApprovals(),
      credentials: ports.session.credentials(),
    }),
  );
  // Tracks which unread Thread roots currently rendered in the Group stream
  // have scrolled outside the visible viewport. Roots absent from the loaded
  // message page are always treated as off-screen.
  const [observedOffscreenThreads, setObservedOffscreenThreads] = createSignal<ReadonlySet<string>>(
    new Set<string>(),
  );
  createEffect(
    () => ({
      active:
        ports.team.group() != null && groupView() === "stream" && ports.chrome.retiring() !== true,
      unreadIds: unreadThreadList()
        .map((entry) => entry.thread)
        .sort()
        .join(","),
      messageCount: ports.session.messages().length,
    }),
    ({ active, unreadIds }) => {
      if (!active || unreadIds === "" || typeof IntersectionObserver !== "function") {
        setObservedOffscreenThreads(new Set<string>());
        return;
      }
      const stream = chatSection?.querySelector<HTMLElement>(".chat__stream");
      if (!stream) {
        setObservedOffscreenThreads(new Set<string>());
        return;
      }
      const wanted = new Set(unreadIds.split(","));
      const elements = new Map<string, HTMLElement>();
      for (const article of stream.querySelectorAll<HTMLElement>("article[data-message]")) {
        const id = article.dataset.message;
        if (id && wanted.has(id)) elements.set(id, article);
      }
      if (elements.size === 0) {
        setObservedOffscreenThreads(new Set<string>());
        return;
      }
      const observer = new IntersectionObserver(
        (entries) => {
          setObservedOffscreenThreads((current) => {
            let next: Set<string> | null = null;
            for (const entry of entries) {
              const id = (entry.target as HTMLElement).dataset.message;
              if (!id) continue;
              const root = entry.rootBounds;
              const measurable =
                (root === null || (root.width > 0 && root.height > 0)) &&
                (entry.boundingClientRect.width > 0 || entry.boundingClientRect.height > 0);
              const offscreen = measurable && !entry.isIntersecting;
              const has = (next ?? current).has(id);
              if (has !== offscreen) {
                if (next === null) next = new Set(current);
                if (offscreen) next.add(id);
                else next.delete(id);
              }
            }
            return next ?? current;
          });
        },
        { root: stream, threshold: 0 },
      );
      for (const element of elements.values()) observer.observe(element);
      return () => {
        observer.disconnect();
        setObservedOffscreenThreads(new Set<string>());
      };
    },
  );
  const offscreenUnreadThreads = createMemo(() => {
    if (!ports.team.group() || groupView() !== "stream") return [];
    const list = unreadThreadList();
    if (list.length === 0) return [];
    const open = threadId();
    const loadedRoots = new Set(ports.session.messages().map((message) => message.id));
    const observed = observedOffscreenThreads();
    return list.filter(
      (entry) =>
        entry.thread !== open && (!loadedRoots.has(entry.thread) || observed.has(entry.thread)),
    );
  });
  const offscreenHasWaiting = createMemo(() =>
    offscreenUnreadThreads().some((entry) => waitingThreadIds().has(entry.thread)),
  );
  // Whether the Threads the view holds came from a successful read. A refresh
  // keeps the rows it shows; only this fact decides what an empty answer means.
  const [summariesLoaded, setSummariesLoaded] = createSignal(false);
  const [summariesLoading, setSummariesLoading] = createSignal(false);
  const [summariesError, setSummariesError] = createSignal<string | null>(null);
  const [tasks, setTasks] = createSignal<TaskView[]>([]);
  const [tasksError, setTasksError] = createSignal<string | null>(null);
  const [taskForm, setTaskForm] = createSignal<TaskForm | null>(null);
  const [boardFilter, setBoardFilter] = createSignal<TaskFilter>(noTaskFilter());
  const [boardFilterOpen, setBoardFilterOpen] = createSignal(false);
  const [restoringGroup, setRestoringGroup] = createSignal(false);
  const [restoreGroupError, setRestoreGroupError] = createSignal<string | null>(null);
  let boardFilterTrigger: HTMLButtonElement | undefined;
  let boardFilterPanel: HTMLDivElement | undefined;
  let appliedSavedGroupViewFor: string | null = null;
  const [localQuotaStatus, setLocalQuotaStatus] = createSignal<QuotaStatusResult | null>(null);
  const quotaStatus = (): QuotaStatusResult | null => {
    const shared = ports.workspace.quotaStatus();
    return shared !== undefined ? shared : localQuotaStatus();
  };
  const [computerCapability, setComputerCapability] = createSignal<ComputerCapability | null>(null);
  const [dismissedQuotaKey, setDismissedQuotaKey] = createSignal<string | null>(null);
  let quotaGeneration = 0;
  let summaryGeneration = 0;
  // The Group the held Threads belong to, so another Group never inherits them.
  const [summariesGroup, setSummariesGroup] = createSignal<string | null>(null);
  let taskGeneration = 0;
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

  // The Page the viewer shows, and the control that opened it so closing the
  // viewer gives the keyboard back. On a wide viewport the viewer is a pane
  // beside the Chat, which stays usable; otherwise it is an overlay: the Chat
  // stays mounted underneath with its draft and scroll.
  const [openPage, setOpenPage] = createSignal<string | null>(null);
  let pageTrigger: HTMLElement | null = null;
  let threadTrigger: HTMLElement | null = null;
  // A phone overlay is a history step of its own. Android's Back action asks
  // the page to step history, so the sheet, Thread, or viewer closes before the
  // Chat beneath it. Wide windows keep the same Escape behavior without a step.
  const overlayClosers: (() => void)[] = [];
  const overlayStack: ChatOverlay[] = [];
  let overlayClosing = false;
  let currentOverlay: ChatOverlay | null = null;
  // Whether the open Page stands beside the Chat: the viewport is wide, and
  // the workspace left for this Chat has room for two panes. A Thread or the
  // Canvas dialog already takes that place, so a Page covers it instead.
  const pageDockWide = createMediaQuery(PAGE_DOCK_MEDIA);
  const groupPhone = createMediaQuery("(max-width: 900px)");
  const pageDocked = () =>
    openPage() !== null &&
    pageDockWide() &&
    !compactThread() &&
    threadId() === null &&
    !canvasOpen();

  function showOverlay(overlay: ChatOverlay) {
    currentOverlay = overlay;
    overlayStack.push(overlay);
    if (overlay.kind === "page") {
      overlayClosers.push(closePageLayer);
      setOpenPage(overlay.page);
    } else if (overlay.kind === "members") {
      overlayClosers.push(closeMembersLayer);
      setMembersOpen(true);
    } else if (overlay.kind === "thread") {
      overlayClosers.push(closeThreadLayer);
      setThreadId(overlay.thread);
    } else if (overlay.kind === "canvas") {
      overlayClosers.push(closeCanvasLayer);
      setCanvasOpen(true);
    } else {
      overlayClosers.push(closeGroupActionLayer);
      setGroupAction(overlay.action);
    }
  }

  function openOverlay(overlay: ChatOverlay) {
    // A reader opened from the Thread returns to that same Thread.
    // The Canvas is a modal document over whichever conversation or panel is
    // open, so it is the one layer that may stack on top of the current one.
    if (
      currentOverlay &&
      !(isReader(overlay) && currentOverlay.kind === "thread") &&
      overlay.kind !== "canvas"
    ) {
      // A Page beside the Chat leaves the Chat usable, so a sheet may open
      // over it; a Thread takes the pane's place instead.
      if (!(currentOverlay.kind === "page" && pageDocked())) return;
      if (overlay.kind === "thread") replaceDockedPage();
    }
    if (compactThread()) {
      history.pushState({ ...(history.state ?? {}), nehaOverlay: overlay }, "");
    }
    showOverlay(overlay);
  }

  // The docked Page layer leaves without giving the keyboard back: the Thread
  // that takes its place is about to take the keyboard itself.
  function replaceDockedPage() {
    const at = overlayClosers.lastIndexOf(closePageLayer);
    if (at !== -1) overlayClosers.splice(at, 1);
    overlayStack.splice(overlayStack.length - 1, 1);
    setOpenPage(null);
    currentOverlay = overlayStack.at(-1) ?? null;
  }

  const closePageLayer = () => {
    setOpenPage(null);
    queueMicrotask(() => {
      if (pageTrigger?.isConnected) pageTrigger.focus();
    });
  };
  const closeMembersLayer = () => setMembersOpen(false);
  const closeThreadLayer = () => {
    setThreadId(null);
    setOpenedThreadFromBoard(false);
    setThreadWide(false);
    setThreadFocusRequest(0);
    queueMicrotask(() => {
      if (threadTrigger?.isConnected) threadTrigger.focus();
    });
  };
  const closeGroupActionLayer = () => setGroupAction(null);
  const closeCanvasLayer = () => setCanvasOpen(false);

  function visibleOverlay(): ChatOverlay | null {
    if (canvasOpen()) return { kind: "canvas" };
    const page = openPage();
    if (page !== null) return { kind: "page", page };
    const thread = threadId();
    if (thread !== null) return { kind: "thread", thread };
    if (membersOpen()) return { kind: "members" };
    const action = groupAction();
    if (action !== null) return { kind: "group-action", action };
    return null;
  }

  function closeOverlay(close: () => void) {
    if (overlayClosing) return;
    const at = overlayClosers.lastIndexOf(close);
    if (at === -1) {
      close();
      currentOverlay = visibleOverlay();
      return;
    }
    const recorded = recordedOverlay(ports.session.conversationId());
    if (
      at === overlayStack.length - 1 &&
      recorded !== null &&
      sameOverlay(recorded, currentOverlay)
    ) {
      // popstate owns the close: removing the closer before stepping history
      // would leave the overlay on screen with nothing left to close it.
      overlayClosing = true;
      history.back();
      return;
    }
    overlayClosers.splice(at, 1);
    overlayStack.splice(at, 1);
    close();
    currentOverlay = overlayStack.at(-1) ?? null;
  }

  // The pure projections (identity, status, composer, timeline) read a flat
  // source. The getters read the ports' accessors, so nothing is copied.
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
    get groupWaitingOn() {
      return ports.team.groupWaitingOn();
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

  async function loadThreads(group: string) {
    const current = ++summaryGeneration;
    if (group !== untrack(summariesGroup)) {
      setSummariesGroup(group);
      setSummaries([]);
      setSummariesLoaded(false);
      setSummariesError(null);
    }
    // Only a first read has nothing to draw while it waits; a refresh keeps
    // the Threads the reader already sees.
    if (!untrack(summariesLoaded)) setSummariesLoading(true);
    setSummariesError(null);
    try {
      const answer = await ports.workspace.commands.command("group_threads_list", {
        group,
      });
      if (current !== summaryGeneration) return;
      const list = Array.isArray(answer) ? answer : [];
      setSummaries(list);
      ports.session.onGroupThreadsLoaded()?.(group, list);
      setSummariesLoaded(true);
      setSummariesLoading(false);
    } catch (reason) {
      if (current !== summaryGeneration) return;
      setSummariesError(messageFor(reason));
      setSummariesLoading(false);
    }
  }

  // The Threads the open Group owns. A Group never shows another one's rows,
  // even in the frame before its own read starts.
  function threadView(): {
    threads: ThreadSummary[];
    loaded: boolean;
    loading: boolean;
    error: string | null;
  } {
    const group = ports.team.group()?.id ?? null;
    if (group === null || summariesGroup() !== group) {
      return { threads: [], loaded: false, loading: true, error: null };
    }
    return {
      threads: summaries(),
      loaded: summariesLoaded(),
      loading: summariesLoading(),
      error: summariesError(),
    };
  }

  async function loadTasks(group: string) {
    const current = ++taskGeneration;
    setTasksError(null);
    try {
      const answer = await ports.workspace.commands.command("task_list", { group });
      if (current !== taskGeneration) return;
      const loaded = Array.isArray(answer) ? answer : [];
      setTasks(loaded);
      const hasActiveTasks = loaded.some((task) => task.state !== "canceled");
      if (!hasActiveTasks && untrack(groupView) === "board") {
        setGroupView("stream");
        writeGroupViewPreference(ports.workspace.account().id, group, "stream");
      }
      const savedView = readGroupViewPreference(ports.workspace.account().id, group);
      if (
        hasActiveTasks &&
        appliedSavedGroupViewFor !== group &&
        untrack(groupView) === "stream" &&
        savedView === "board"
      ) {
        appliedSavedGroupViewFor = group;
        setGroupView("board");
      } else if (!hasActiveTasks && appliedSavedGroupViewFor !== group && savedView === "board") {
        appliedSavedGroupViewFor = group;
        writeGroupViewPreference(ports.workspace.account().id, group, "stream");
      } else if (appliedSavedGroupViewFor !== group) {
        appliedSavedGroupViewFor = group;
      }
    } catch (reason) {
      if (current !== taskGeneration) return;
      setTasksError(messageFor(reason));
    }
  }

  // The Group the view's own controls were reset for. A refresh replaces the
  // Group object without the reader leaving it, so an open Thread must survive
  // the new object: only a different Group resets the view.
  let groupIdentity: string | null | undefined;
  createEffect(
    () =>
      [
        ports.team.group()?.id,
        ports.session.conversationId(),
        ports.chrome.retiring() === true,
        groupViewRequest(),
        ports.workspace.account().id,
      ] as const,
    ([group, conversationId, retiring, asked, accountId]) => {
      const known = groupIdentity;
      groupIdentity = group;
      const different = known !== group;
      if (different) {
        if (known !== undefined) {
          threadUploadAbort.abort();
          threadUploadAbort = new AbortController();
        }
        // A search result or another surface may have asked for a view by
        // group and view directly. It wins over the stored preference and does
        // not depend on that preference having reached localStorage.
        const matching = asked !== null && group !== undefined && asked.group === group;
        const requested = matching ? asked.view : "stream";
        if (matching) clearGroupViewRequest();
        // Canvas is a modal document now: a request opens it over the group
        // without replacing the selected conversation view.
        if (requested === "canvas") {
          setGroupView("stream");
          if (group !== undefined) untrack(openCanvas);
        } else {
          const saved =
            !matching && group !== undefined ? readGroupViewPreference(accountId, group) : "stream";
          const preferred: GroupMainView = matching
            ? requested === "threads" || requested === "board"
              ? requested
              : "stream"
            : saved === "threads"
              ? "threads"
              : "stream";
          setGroupView(preferred);
        }
        appliedSavedGroupViewFor = matching ? (group ?? null) : null;
        setBoardFilter(noTaskFilter());
        setBoardFilterOpen(false);
        setRestoreGroupError(null);
        setOpenedThreadFromBoard(false);
        setThreadWide(false);
        setThreadFocusRequest(0);
        setThreadLocateRequest(null);
        // The Threads belong to the Group that left: a later answer about it
        // cannot make this Group's list empty, and a return to the same Group
        // starts from its own first read again.
        summaryGeneration += 1;
        setSummariesGroup(null);
        setSummaries([]);
        setSummariesLoaded(false);
        setSummariesLoading(false);
        setSummariesError(null);
        setTasks([]);
        setTaskForm(null);
      }
      // A deep link records the Thread it opens in history after the Group
      // arrives, so every answer about the Group offers to restore it. A Group
      // refreshed in place leaves an open Thread open.
      const overlay = recordedOverlay(conversationId);
      if (overlay) restoreRecordedOverlay(conversationId, retiring);
      else if (different) setThreadId(null);
    },
  );
  createEffect(
    () =>
      [
        ports.team.group()?.id,
        ports.chrome.retiring() === true,
        ports.team.threadRequest(),
        pageDocked(),
        // Track blocking overlays so closing the top overlay re-runs this effect
        // until the requested Thread can open.
        openPage(),
        threadId(),
        membersOpen(),
        groupAction(),
        canvasOpen(),
      ] as const,
    ([groupId, retiring, request, dockedPage]) => {
      if (retiring || !request || request.group !== groupId) return;
      if (
        currentOverlay !== null &&
        currentOverlay.kind !== "thread" &&
        !(currentOverlay.kind === "page" && dockedPage)
      ) {
        const closer = overlayClosers.at(-1);
        if (closer !== undefined) {
          untrack(() => closeOverlay(closer));
          return;
        }
      }
      ports.team.onClearThreadRequest?.();
      untrack(() => openThread(request.thread));
    },
  );
  // Keep embedded 1:1 `task_ref` Cards in sync with live WebSocket Task events
  // without reloading the entire Chat (only runs when `task_ref` Cards exist).
  const chatTaskRefIds = createMemo(() => {
    if (ports.team.group()) return [] as string[];
    const ids: string[] = [];
    for (const message of ports.session.messages()) {
      if (!message.card) continue;
      const ref = taskRefCardReference(message.card);
      if (ref && !ids.includes(ref.task)) {
        ids.push(ref.task);
      }
    }
    return ids;
  });
  let chatRefTaskTimer: ReturnType<typeof setTimeout> | null = null;
  const clearChatRefTaskTimer = () => {
    if (chatRefTaskTimer !== null) {
      clearTimeout(chatRefTaskTimer);
      chatRefTaskTimer = null;
    }
  };
  onCleanup(() => {
    chatRefTaskGeneration += 1;
    clearChatRefTaskTimer();
  });
  createEffect(
    () =>
      [
        ports.session.conversationId(),
        ports.chrome.retiring() === true,
        chatTaskRefIds().join(","),
        ports.workspace.taskEvents() ?? 0,
      ] as const,
    ([conversationId, retiring, joined, events], previous) => {
      const switched = previous === undefined || previous[0] !== conversationId;
      if (switched || joined === "") {
        chatRefTaskGeneration += 1;
        clearChatRefTaskTimer();
        setChatRefTasks({});
      }
      if (retiring) {
        chatRefTaskGeneration += 1;
        clearChatRefTaskTimer();
        return;
      }
      if (joined === "" || switched) return;
      // On initial mount or conversation switch, `chat_read` already enriched
      // embedded `task_ref` Cards; only poll `task_show` when `taskEvents`
      // actually advances while this Chat is active, coalescing rapid bursts.
      const previousEvents = previous[3];
      if (events === 0 || events === previousEvents) return;
      const ids = joined.split(",");
      const current = ++chatRefTaskGeneration;
      clearChatRefTaskTimer();
      chatRefTaskTimer = setTimeout(() => {
        chatRefTaskTimer = null;
        if (current !== chatRefTaskGeneration) return;
        void Promise.all(
          ids.map(async (taskId) => {
            try {
              const shown = await ports.workspace.commands.command("task_show", { task: taskId });
              return shown ? ([taskId, shown] as const) : null;
            } catch {
              return null;
            }
          }),
        ).then((entries) => {
          if (current !== chatRefTaskGeneration) return;
          const next: Record<string, TaskView> = {};
          for (const entry of entries) {
            if (entry !== null) next[entry[0]] = entry[1];
          }
          setChatRefTasks(next);
        });
      }, 40);
    },
  );
  createEffect(
    () =>
      [
        ports.team.group()?.id,
        ports.session.messages().at(-1)?.id,
        ports.session.status(),
        // A Subagent changing its Thread's background is a change the Group's
        // own state may not carry, so the Thread list reads again for it.
        ports.team.group()?.background,
      ] as const,
    ([group]) => {
      if (group) void loadThreads(group);
    },
  );

  // A search result or another surface asks the open Group to show a view. The
  // request lands here so the mounted Chat changes in place instead of waiting
  // for the next mount to read the preference.
  createEffect(
    () => ({
      asked: groupViewRequest(),
      group: ports.team.group()?.id ?? null,
      thread: untrack(() => threadId()),
    }),
    (asked) => {
      if (asked.asked === null || asked.group === null || asked.asked.group !== asked.group) return;
      clearGroupViewRequest();
      if (asked.asked.view === "canvas") {
        // Keep the conversation and Thread behind the Canvas, exactly as open.
        untrack(openCanvas);
        return;
      }
      if (asked.thread !== null) closeThread();
      setGroupView(
        asked.asked.view === "threads"
          ? "threads"
          : asked.asked.view === "board"
            ? "board"
            : "stream",
      );
    },
  );
  // A search result or another surface asks for one Page of this conversation
  // to open in its viewer. The request lands here so an open Chat opens the
  // Page at once and a Chat that mounts for it opens it as it arrives. It is
  // consumed once: reopening the conversation never reopens the Page.
  createEffect(
    () =>
      [
        ports.session.conversationId(),
        ports.chrome.retiring() === true,
        pageOpenRequest(),
        // The overlays decide what gives way; each is a signal, so a sheet
        // that closes re-offers the request.
        openPage(),
        threadId(),
        membersOpen(),
        groupAction(),
        canvasOpen(),
      ] as const,
    ([conversationId, retiring, asked]) => {
      if (asked === null || asked.conversation !== conversationId || retiring) return;
      if (Date.now() - asked.at > PAGE_OPEN_REQUEST_TTL_MS) {
        clearPageOpenRequest();
        return;
      }
      // A Page already open gives way to the asked one.
      if (currentOverlay?.kind === "page") {
        clearPageOpenRequest();
        untrack(() => showPage(asked.page));
        return;
      }
      // A sheet over the Chat closes first, the way its own Back would close
      // it; a Thread stays beneath the viewer.
      if (currentOverlay !== null && currentOverlay.kind !== "thread") {
        const closer = overlayClosers.at(-1);
        if (closer !== undefined) closeOverlay(closer);
        return;
      }
      clearPageOpenRequest();
      untrack(() => showPage(asked.page));
    },
  );
  createEffect(
    () =>
      [
        ports.team.group()?.id,
        ports.session.messages().at(-1)?.id,
        ports.workspace.taskEvents(),
      ] as const,
    ([group]) => {
      if (!group) return;
      void loadTasks(group);
    },
  );
  createEffect(
    () =>
      ports.workspace.quotaStatus() !== undefined
        ? null
        : ports.chrome.retiring() === true || ports.session.status() === "working"
          ? null
          : `${ports.session.conversationId()}:${ports.session.status()}`,
    (key, previous) => {
      if (
        key === null ||
        key === previous ||
        typeof ports.workspace.commands?.command !== "function"
      ) {
        return;
      }
      const generation = ++quotaGeneration;
      void Promise.resolve(ports.workspace.commands.command("quota_status"))
        .then((answer) => {
          if (generation === quotaGeneration && answer && typeof answer === "object") {
            setLocalQuotaStatus(answer);
          }
        })
        .catch(() => {
          // Older Spaces or offline states omit quota_status; keep chat uninterrupted.
        });
    },
  );
  createEffect(
    () =>
      ports.workspace.quotaStatus() === undefined || ports.chrome.retiring() === true
        ? null
        : ports.session.status(),
    (next, previous) => {
      if (previous === "working" && next !== null && next !== "working") {
        void ports.workspace.onRefreshQuotaStatus?.();
      }
    },
  );

  // Whether this Chat's Hosted Computer bills its running time, or whether the
  // Operator paused Hosted Compute. A billed Computer spends Deployment credit
  // and its owner's Space quota no matter which Model the Bot runs.
  createEffect(
    () => {
      if (ports.workspace.computerCapability() !== undefined) return false;
      const computer = ports.session.computer();
      return computer?.kind === "hosted" ? computer.id : null;
    },
    (id) => {
      if (id === false) return;
      if (id === null) {
        setComputerCapability(null);
        return;
      }
      let live = true;
      void Promise.resolve(ports.workspace.commands.command("computer_capabilities"))
        .then((answer) => {
          if (live && answer && typeof answer === "object") setComputerCapability(answer);
        })
        .catch(() => {
          // An older Space omits the Compute fields; the banner falls back to
          // the deployment credit it can still read.
        });
      return () => {
        live = false;
      };
    },
  );
  const resolvedComputerCapability = (): ComputerCapability | null => {
    const shared = ports.workspace.computerCapability();
    return shared !== undefined ? shared : computerCapability();
  };
  // A Hosted Computer runs on a Worker only when the Space supports Compute; a
  // process-local Hosted Computer has no Worker for the pause to stop.
  const hostedComputer = (): boolean =>
    ports.session.computer()?.kind === "hosted" &&
    computerComputeSupported(resolvedComputerCapability());
  // Whether this Computer bills its running time: only a Worker-backed Hosted
  // Computer at a rate above zero spends Deployment credit and the owner's
  // quota. The Compute pause has its own banner gate, so a pause alone does not
  // make it billed.
  const billedComputer = (): boolean => {
    const computer = ports.session.computer();
    if (computer === null || computer.kind !== "hosted") return false;
    const capability = resolvedComputerCapability();
    return (
      computerComputeSupported(capability) && (capability?.compute_rate_micro_usd_per_hour ?? 0) > 0
    );
  };
  // Hosted Compute belongs to the Computer's owner, whatever Bot runs work
  // there. A viewer of another User's billed Computer pays nothing for it, so
  // the viewer's own monthly amount never stands in for the owner's limit.
  const ownsBilledComputer = (): boolean =>
    billedComputer() && ports.session.computer()?.owner === ports.workspace.account().id;
  const viewerIsAdmin = (): boolean =>
    ports.workspace.account().role === "owner" || ports.workspace.account().role === "admin";
  // Compute has its own Deployment switch, independent of the Model pause. The
  // quota read refreshes every round while the capability read can still hold
  // the state from when the Computer was opened, so either may name the pause.
  const computePaused = (): boolean => {
    const current = quotaStatus() as
      | (QuotaStatusResult & { hosted_compute_paused?: boolean })
      | null;
    return (
      current?.hosted_compute_paused === true ||
      resolvedComputerCapability()?.compute_paused === true
    );
  };

  // The Space resolves the level a following Bot runs at. The composer's
  // Model value names it, so the reader sees the level without opening the
  // Bot panel. A failed read leaves the level out rather than guessing.
  const [spaceDefault, setSpaceDefault] = createSignal<{
    thinking: ThinkingLevel | null;
    preference: ThinkingLevel | null;
    allowPersonalProviders: boolean | null;
  }>({ thinking: null, preference: null, allowPersonalProviders: null });
  let thinkingRequest = 0;
  createEffect(
    () => ports.workspace.spaceSettings(),
    (settings) => {
      if (!settings) return;
      setSpaceDefault({
        thinking: settings.default_thinking ?? null,
        preference: settings.default_thinking_preference ?? null,
        allowPersonalProviders: settings.allow_personal_providers === true,
      });
    },
  );
  createEffect(
    () => ports.workspace.models()?.find((model) => model.is_default)?.id ?? "",
    (_defaultModelId, previousDefaultModelId) => {
      // When the shell already read `space_settings` during workspace boot,
      // adopt it on mount without issuing a duplicate RPC; only re-read when
      // the default Model changes afterwards.
      if (
        previousDefaultModelId === undefined &&
        untrack(() => ports.workspace.spaceSettings() != null)
      ) {
        return;
      }
      const request = ++thinkingRequest;
      // A new default Model makes the previous answer stale before the read
      // starts; leaving it in place would name the wrong level meanwhile.
      setSpaceDefault((current) => ({
        thinking: null,
        preference: null,
        allowPersonalProviders: current.allowPersonalProviders,
      }));
      if (typeof ports.workspace.commands?.command !== "function") return;
      void Promise.resolve(ports.workspace.commands.command("space_settings"))
        .then((answer) => {
          if (request === thinkingRequest) {
            setSpaceDefault({
              thinking: answer?.default_thinking ?? null,
              preference: answer?.default_thinking_preference ?? null,
              allowPersonalProviders: answer?.allow_personal_providers === true,
            });
          }
        })
        .catch(() => {
          if (request === thinkingRequest) {
            setSpaceDefault({
              thinking: null,
              preference: null,
              allowPersonalProviders: false,
            });
          }
        });
    },
  );
  onCleanup(() => {
    thinkingRequest += 1;
  });

  // The shell's live Space policy answers first after a SpaceUpdated event;
  // until it has one, this view's own policy read is the answer.
  const allowPersonalProviders = (): boolean | null => {
    const shared = ports.workspace.allowPersonalProviders();
    return shared !== undefined ? shared : spaceDefault().allowPersonalProviders;
  };
  const personalModelsAllowed = (): boolean => allowPersonalProviders() !== false;
  // The one reason worth naming for an unavailable Model: the Bot is pinned
  // to a Personal Model the Space turned off, so the reader can switch instead
  // of meeting a generic unavailable message.
  const personalModelDisabled = (): boolean => {
    const bot = ports.team.bot();
    const models = ports.workspace.models();
    return Boolean(bot && models && botPersonalModelDisabled(bot, models, personalModelsAllowed()));
  };

  const activeModel = createMemo(() => {
    const bot = ports.team.bot();
    const models = ports.workspace.models();
    if (!bot || !models || models.length === 0) return undefined;
    return resolvedBotModel(bot, models);
  });

  const activeModelScope = createMemo<ProviderScope | null>(() => {
    const resolved = activeModel();
    return resolved ? (resolved.scope ?? "space") : null;
  });

  // In a Group Chat `ports.bot` is null; inspect the Models resolved by the
  // Group's Bot members (falling back to the Space default Model when the
  // Group has no Bot members) so Free Deployment Models and BYOK Spaces do not
  // trigger false Deployment credit or pause banners.
  const groupModelState = createMemo(() => {
    const group = ports.team.group();
    const models = ports.workspace.models();
    if (!group || !models) return null;
    const botById = new Map((ports.team.bots() ?? []).map((bot) => [bot.id, bot]));
    const memberBots = group.members
      .filter((entry) => entry.member.kind === "bot")
      .map((entry) => botById.get(entry.member.id))
      .filter((bot): bot is Bot => bot !== undefined);
    const spaceDefault = models.find(
      (known) => known.is_default && (known.scope ?? "space") !== "personal",
    );
    const resolved: (Model | undefined)[] =
      memberBots.length > 0
        ? memberBots.map((bot) => resolvedBotModel(bot, models))
        : [spaceDefault];
    const deploymentModels = resolved.filter(
      (model): model is Model => model !== undefined && (model.scope ?? "space") === "deployment",
    );
    const hasUnresolved = resolved.some((model) => model === undefined);
    return {
      deploymentModels,
      hasUnresolved,
      hasSpaceDefault: spaceDefault !== undefined,
    };
  });

  const hasDeploymentModels = createMemo(() =>
    (ports.workspace.models() ?? []).some((model) => (model.scope ?? "space") === "deployment"),
  );

  const deploymentCreditGate = createMemo(() =>
    deploymentCreditGateOf(quotaStatus()?.deployment_credit),
  );

  const activeDeploymentModelBlocked = createMemo(() => {
    const active = activeModel();
    return active !== undefined && isDeploymentModelBlocked(active, deploymentCreditGate());
  });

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
      untrack(() => openThread(thread));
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

  const modelReadiness = createMemo<BotModelReadiness>(() => {
    const group = ports.team.group();
    const bot = ports.team.bot();
    if (group || !bot || unavailable()) return "ready";
    // The Model list is still loading: the calm Chat stays and no onboarding
    // card flashes. Only the send gate below treats the Bot as not ready.
    const models = ports.workspace.models();
    if (models === undefined) return "ready";
    return botModelReadiness(
      bot,
      models,
      ports.workspace.providers() ?? [],
      personalModelsAllowed(),
      deploymentCreditGate(),
    );
  });
  const modelsLoaded = createMemo(() => ports.workspace.models() !== undefined);

  const privateOwnBot = () => {
    const bot = ports.team.bot();
    if (!bot || bot.owner !== ports.workspace.account().id || bot.access.kind !== "owner_only")
      return false;
    return !(ports.workspace.groups() ?? []).some((group) =>
      group.members.some((member) => member.member.kind === "bot" && member.member.id === bot.id),
    );
  };

  const canSwitchModel = createMemo(() => {
    const bot = ports.team.bot();
    const models = ports.workspace.models();
    const providers = ports.workspace.providers() ?? [];
    if (!bot || !models || bot.owner !== ports.workspace.account().id || !ports.session.onBotModel)
      return false;
    const allowPersonal = privateOwnBot() && personalModelsAllowed();
    const gate = deploymentCreditGate();
    return models.some(
      (model) =>
        model.tools &&
        modelUsable(model, providers) &&
        !isDeploymentModelBlocked(model, gate) &&
        (model.scope !== "personal" || allowPersonal),
    );
  });

  // The onboarding a loaded, empty one-to-one Chat shows in place of its
  // ordinary empty state. A template Bot's own starter prompts need no Model,
  // and a ready alternative Model leaves the composer's capsule as the one
  // action.
  const emptyOnboarding = createMemo(() => {
    if (!ports.session.conversationLoaded() || ports.team.group() != null || unavailable()) {
      return null;
    }
    const bot = ports.team.bot();
    if (!bot) return null;
    const readiness = modelReadiness();
    if (readiness === "ready") return null;
    if (readiness === "model_unavailable" && canSwitchModel()) return null;
    if (ports.session.draft() === "" && templateSuggestionsFrom(bot.starter_prompts) !== null) {
      return null;
    }
    return { bot, readiness };
  });

  const firstRunWelcome = () =>
    !timeline.hasContent() && emptyOnboarding()?.readiness === "needs_setup";

  const quotaBanner = createMemo<{
    key: string;
    tone?: "info" | "warning";
    text: string;
    actionKind?: "switch_model" | "connect_provider" | "connect_personal";
    billingUrl?: string;
    supportUrl?: string;
    supportLabel?: string;
  } | null>(() => {
    if (
      firstRunWelcome() ||
      (!ports.session.conversationLoaded() && modelReadiness() === "needs_setup")
    ) {
      return null;
    }
    const current = quotaStatus();
    if (!current) return null;
    const scope = activeModelScope();
    const active = activeModel();
    const hasDeployment = hasDeploymentModels();
    const groupModels = groupModelState();
    const groupUnresolvedDeployment =
      groupModels !== null &&
      groupModels.hasUnresolved &&
      !groupModels.hasSpaceDefault &&
      hasDeployment;
    const groupDeploymentRelevant =
      groupModels !== null &&
      (groupModels.deploymentModels.length > 0 || groupUnresolvedDeployment);
    const activeIsFreeDeployment =
      ports.team.group() != null
        ? groupModels !== null &&
          groupModels.deploymentModels.length > 0 &&
          groupModels.deploymentModels.every(isFreeDeploymentModel) &&
          !groupUnresolvedDeployment
        : active !== undefined && isFreeDeploymentModel(active);
    const hosted = hostedComputer();
    const billed = billedComputer();
    const owned = ownsBilledComputer();
    const ownsHosted = hosted && ports.session.computer()?.owner === ports.workspace.account().id;
    const billingUrl = ports.workspace.billingUrl() ?? undefined;
    const creditActionKind = ():
      | "switch_model"
      | "connect_provider"
      | "connect_personal"
      | undefined => {
      if (modelReadiness() === "ready") return undefined;
      if (canSwitchModel()) return "switch_model";
      if (viewerIsAdmin() && ports.actions.onOpenModelsSettings) return "connect_provider";
      if (
        !viewerIsAdmin() &&
        privateOwnBot() &&
        personalModelsAllowed() &&
        ports.actions.onOpenPersonalModelsSettings
      ) {
        return "connect_personal";
      }
      return undefined;
    };
    // A paused Hosted Computer stops whatever Model the Bot runs, and the
    // Deployment's Compute switch reaches free Workers too, so the pause shows
    // without waiting for a rate.
    if (hosted && computePaused()) {
      const supportUrl = current.deployment_credit?.billing_support_url ?? undefined;
      return {
        key: "compute-paused",
        text: t("chat.quotaBanner.computePaused"),
        supportUrl,
        supportLabel: supportUrl ? t("credit.contactOperator") : undefined,
      };
    }
    // Personal Models bypass Space monthly quotas and Deployment credits. A
    // Hosted Computer still obeys Operator suspension and (when billed) its
    // owner's Account credit or Space monthly limit.
    if (scope === "personal" && !hosted) return null;
    const credit = current.deployment_credit;
    const deploymentScopeRelevant =
      ports.team.group() != null
        ? groupDeploymentRelevant
        : scope === "deployment" || (scope === null && hasDeployment);
    const creditRelevant =
      credit !== undefined &&
      (ports.team.group() != null
        ? (billed && owned) || groupDeploymentRelevant
        : (billed && owned) ||
          scope === "deployment" ||
          (scope === null &&
            (hasDeployment ||
              credit.granted_micro_usd > 0 ||
              credit.global_paused ||
              credit.suspended)));
    if (credit?.suspended && (creditRelevant || ownsHosted)) {
      const admin = viewerIsAdmin();
      const personal =
        personalModelsAllowed() && !canSwitchModel()
          ? ` ${t("chat.quotaBanner.personalModelHint")}`
          : "";
      const supportUrl = credit.billing_support_url ?? undefined;
      return {
        key: "credit-suspended",
        text:
          t(
            admin
              ? "chat.quotaBanner.creditSuspendedAdmin"
              : "chat.quotaBanner.creditSuspendedMember",
          ) + personal,
        actionKind: creditActionKind(),
        billingUrl,
        supportUrl,
        supportLabel: supportUrl ? t("credit.contactOperator") : undefined,
      };
    }
    // `global_paused` stops managed Models only; Compute has its own switch
    // and the banner above names it. Check before spentCredit and cover
    // `scope === null && hasDeployment` because the server drops `is_default`
    // while managed Models are paused.
    if (credit?.global_paused && deploymentScopeRelevant) {
      const admin = viewerIsAdmin();
      const personal =
        personalModelsAllowed() && !canSwitchModel()
          ? ` ${t("chat.quotaBanner.personalModelHint")}`
          : "";
      const supportUrl = credit.billing_support_url ?? undefined;
      return {
        key: "credit-paused",
        tone: "warning",
        text:
          t(admin ? "chat.quotaBanner.creditPausedAdmin" : "chat.quotaBanner.creditPausedMember") +
          personal,
        actionKind: creditActionKind(),
        billingUrl,
        supportUrl,
        supportLabel: supportUrl ? t("credit.contactOperator") : undefined,
      };
    }
    // A Free Deployment Model stays ready at zero credits when not paused or
    // suspended. Only an owned billed Hosted Computer still needs credits;
    // otherwise fall through so shared-Computer draining banners still render.
    if (activeIsFreeDeployment && credit?.exhausted && billed && owned) {
      return {
        key: "compute-credit-exhausted",
        text: t("chat.quotaBanner.computeExhausted"),
        billingUrl,
        supportUrl: credit.billing_support_url ?? undefined,
      };
    }
    // `exhausted` also folds in a Model-only global pause. A paused balance is
    // not a spent one, so name spent credit only when the balance is actually
    // gone (or a Deployment Model remains paused).
    const spentCredit =
      credit !== undefined &&
      credit.exhausted &&
      (!credit.global_paused || credit.remaining_micro_usd === 0);
    if (creditRelevant && spentCredit && !activeIsFreeDeployment) {
      const admin = viewerIsAdmin();
      const unfunded = credit.granted_micro_usd === 0;
      const parts = [
        t(
          unfunded
            ? admin
              ? "chat.quotaBanner.creditUnfundedAdmin"
              : "chat.quotaBanner.creditUnfundedMember"
            : admin
              ? "chat.quotaBanner.creditExhaustedAdmin"
              : "chat.quotaBanner.creditExhaustedMember",
        ),
      ];
      if (!unfunded && personalModelsAllowed() && !canSwitchModel()) {
        parts.push(t("chat.quotaBanner.personalModelHint"));
      }
      if (billed && owned) parts.push(t("chat.quotaBanner.computeFilesKept"));
      return {
        key: unfunded ? "credit-unfunded" : "credit-exhausted",
        text: parts.join(" "),
        actionKind: creditActionKind(),
        billingUrl,
        supportUrl: credit.billing_support_url ?? undefined,
      };
    }
    // The viewer's own Space quota governs Space-shared Model spend (and
    // Hosted Compute on single-Space Hosted Deployments where no Deployment
    // credit exists). Deployment Models and multi-Space Hosted Compute draw
    // exclusively from Account Deployment credit and never from the Space
    // monthly limit.
    const memberRelevant = scope === "space" || (credit === undefined && owned);
    const member = memberRelevant ? current.member : null;
    if (member?.exhausted) {
      const files =
        credit === undefined && billed && owned ? ` ${t("chat.quotaBanner.computeFilesKept")}` : "";
      return {
        key: `member-exhausted:${member.month_key}`,
        text:
          t(
            viewerIsAdmin()
              ? "chat.quotaBanner.memberExhaustedAdmin"
              : "chat.quotaBanner.memberExhausted",
            {
              spent: formatMicroUsd(member.spent_micro_usd),
              limit: formatMicroUsd(member.limit_micro_usd ?? 0),
            },
          ) + files,
      };
    }
    // A Hosted Computer this viewer does not own still stops on its owner's
    // limit, Account credit, or Operator suspension. The banner stays generic
    // and never discloses another User's amounts.
    const computer = ports.session.computer();
    if (hosted && !ownsHosted && computer?.draining_reason) {
      const drain = quotaFailureOf(undefined, computer.draining_reason);
      if (drain === "compute_owner_limit") {
        return { key: "compute-owner-limit", text: t("chat.quotaBanner.computeOwnerLimit") };
      }
      if (drain === "compute_credit") {
        return { key: "compute-owner-credit", text: t("chat.quotaBanner.computeOwnerCredit") };
      }
      if (drain === "compute_suspended") {
        return {
          key: "compute-owner-suspended",
          text: t("chat.quotaBanner.computeOwnerSuspended"),
        };
      }
      if (drain === "compute_unavailable") {
        return { key: "compute-unavailable", text: t("chat.quotaBanner.computeUnavailable") };
      }
      if (drain === "compute_paused") {
        return { key: "compute-paused", text: t("chat.quotaBanner.computePaused") };
      }
    }
    if (creditRelevant && credit.low_credit && !(activeIsFreeDeployment && !(billed && owned))) {
      return {
        key: "credit-low",
        text: t("chat.quotaBanner.creditLow", {
          remaining: formatCreditsRemaining(credit.remaining_micro_usd),
          granted: formatCredits(credit.granted_micro_usd),
        }),
        billingUrl,
        supportUrl: credit.billing_support_url ?? undefined,
      };
    }
    if (member?.low_quota) {
      return {
        key: `member-low:${member.month_key}`,
        text: t(
          viewerIsAdmin() ? "chat.quotaBanner.memberLowAdmin" : "chat.quotaBanner.memberLow",
          {
            spent: formatMicroUsd(member.spent_micro_usd),
            limit: formatMicroUsd(member.limit_micro_usd ?? 0),
            month: member.month_key,
          },
        ),
      };
    }
    return null;
  });

  const visibleQuotaBanner = createMemo(() => {
    const banner = quotaBanner();
    return banner && dismissedQuotaKey() !== banner.key ? banner : null;
  });

  // A Model is unavailable but another one this reader can write is ready:
  // the composer's capsule becomes the one action, and its send press opens
  // the chooser. The readiness itself stays model_unavailable, and sending
  // still travels through the blocked gate and the Space's own refusal.
  const hasModelChoice = createMemo(
    () => modelsLoaded() && modelReadiness() === "model_unavailable" && canSwitchModel(),
  );

  const modelBlockedPlaceholder = (): string | undefined => {
    const readiness = modelReadiness();
    const bot = ports.team.bot();
    if (readiness === "ready" || !bot) return undefined;
    if (hasModelChoice()) return undefined;
    return t(
      readiness === "needs_setup"
        ? "chat.placeholder.needsModel"
        : "chat.placeholder.modelUnavailable",
      { name: bot.name },
    );
  };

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

  // Brief non-persisted ready confirmation when a Bot transitions from needing
  // a Model to ready during the current visit, focusing the unlocked composer.
  const [justConnected, setJustConnected] = createSignal(false);
  let readinessConversation: string | null = null;
  let lastReadiness: BotModelReadiness = "ready";
  createEffect(
    () => [ports.session.conversationId(), modelReadiness()] as const,
    ([conversationId, current]) => {
      if (readinessConversation !== conversationId) {
        readinessConversation = conversationId;
        lastReadiness = current;
        setJustConnected(false);
        return;
      }
      const becameReady = lastReadiness !== "ready" && current === "ready";
      lastReadiness = current;
      if (becameReady) {
        setJustConnected(true);
        queueMicrotask(() => {
          if (!ports.chrome.retiring() && !document.querySelector('[role="dialog"], dialog')) {
            composer.focus();
          }
        });
      } else if (current !== "ready") {
        setJustConnected(false);
      }
    },
  );
  let messagesWhenConnected = 0;
  createEffect(
    () => [justConnected(), ports.session.messages().length] as const,
    ([connected, count]) => {
      if (!connected) {
        messagesWhenConnected = count;
        return;
      }
      if (count > messagesWhenConnected) setJustConnected(false);
    },
  );

  // A view the page is retiring takes its overlays with it, so a hidden Chat
  // never keeps a viewer, Thread, or member sheet over the surface that replaced it.
  createEffect(
    () => (ports.chrome.retiring() ? ports.session.conversationId() : null),
    (conversationId) => {
      if (conversationId === null) return;
      threadUploadAbort.abort();
      threadUploadAbort = new AbortController();
      for (const close of overlayClosers.splice(0)) close();
      overlayStack.splice(0);
      overlayClosing = false;
      currentOverlay = null;
      if (recordedOverlay(conversationId) !== null) {
        history.replaceState({ ...(history.state ?? {}), nehaOverlay: null }, "");
      }
    },
  );

  // A Page Card opens the Page's current version. The Card itself names only the
  // version its Message showed, and never asks for content.
  function showPage(page: string) {
    // Another Page chosen while a Page is open swaps it: one viewer, one
    // layer, and the same way back (docked or over the Chat).
    if (currentOverlay?.kind === "page") {
      const next: ChatReader = {
        kind: "page",
        page,
        ...(currentOverlay.thread ? { thread: currentOverlay.thread } : {}),
      };
      const at = overlayStack.length - 1;
      if (overlayStack[at]?.kind === "page") overlayStack[at] = next;
      else overlayStack.push(next);
      currentOverlay = next;
      setOpenPage(page);
      if (compactThread() && recordedOverlay(ports.session.conversationId())?.kind === "page") {
        history.replaceState({ ...(history.state ?? {}), nehaOverlay: next }, "");
      }
      return;
    }
    pageTrigger = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    const thread = currentOverlay?.kind === "thread" ? currentOverlay.thread : null;
    openOverlay({ kind: "page", page, ...(thread ? { thread } : {}) });
  }

  function closePage() {
    closeOverlay(closePageLayer);
  }

  function openMembers() {
    openOverlay({ kind: "members" });
  }

  function closeMembers() {
    closeOverlay(closeMembersLayer);
  }

  function openThread(thread: string, focus = false, fromBoard = false) {
    if (threadId() === thread) {
      if (fromBoard) setOpenedThreadFromBoard(true);
      if (focus) setThreadFocusRequest(++threadFocusSerial);
      return;
    }
    // A Page beside the Chat gives way to the Thread; any other overlay keeps
    // its place and refuses the Thread.
    if (
      currentOverlay !== null &&
      currentOverlay.kind !== "thread" &&
      !(currentOverlay.kind === "page" && pageDocked())
    ) {
      return;
    }
    setOpenedThreadFromBoard(fromBoard);
    threadTrigger = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    setThreadFocusRequest(focus ? ++threadFocusSerial : 0);
    if (currentOverlay?.kind === "thread") {
      currentOverlay = { kind: "thread", thread };
      const at = overlayStack.length - 1;
      if (at >= 0) overlayStack[at] = { kind: "thread", thread };
      setThreadId(thread);
      if (compactThread() && recordedOverlay(ports.session.conversationId())?.kind === "thread") {
        history.replaceState(
          { ...(history.state ?? {}), nehaOverlay: { kind: "thread", thread } },
          "",
        );
      }
      const group = ports.team.group();
      if (group) void loadThreads(group.id);
      return;
    }
    const group = ports.team.group();
    if (group) void loadThreads(group.id);
    openOverlay({ kind: "thread", thread });
  }

  function closeThread() {
    setThreadLocateRequest(null);
    closeOverlay(closeThreadLayer);
  }

  function openCanvas() {
    if (!ports.team.group() || ports.chrome.retiring() || canvasOpen()) return;
    openOverlay({ kind: "canvas" });
  }

  function closeCanvas() {
    closeOverlay(closeCanvasLayer);
  }

  function chooseGroupView(view: GroupView) {
    if (!ports.team.group()) return;
    if (view === "canvas") {
      openCanvas();
      return;
    }
    const next: GroupMainView =
      view === "threads" ? "threads" : view === "board" ? "board" : "stream";
    const group = ports.team.group();
    if (!group) return;
    writeGroupViewPreference(ports.workspace.account().id, group.id, next);
    if (next === groupView()) return;
    setGroupView(next);
    if (threadId() !== null) closeThread();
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

  function openGroupAction(action: GroupAction) {
    openOverlay({ kind: "group-action", action });
  }

  function closeGroupAction() {
    closeOverlay(closeGroupActionLayer);
  }

  // One process list and one coding-conversation layer per Chat surface: the
  // header summary and menu, message entries, directory, and reader all read
  // these rows instead of subscribing again.
  const processList = createProcessList(ports.workspace.commands, () => ({
    chat: ports.session.conversationId(),
  }));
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
  // Group shows the same fact in its header count and each topic's live row.
  let codingBarEl: HTMLDivElement | undefined;
  let lastCodingBarHeight = 0;
  createEffect(
    () => (!ports.team.group() || !groupPhone()) && coding.hostDirectory().active.length > 0,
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

  const streamContent = () => (
    <>
      <Show when={!unavailable()}>
        <ChatScreen
          account={ports.workspace.account()}
          computer={ports.session.computer()}
          localComputerId={ports.session.localComputerId()}
          screenOpen={ports.chrome.screenOpen()}
          bot={ports.team.bot()}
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
      <Show when={ports.team.group() && offscreenUnreadThreads().length > 0}>
        {(() => {
          const list = () => offscreenUnreadThreads();
          const single = () => (list().length === 1 ? list()[0] : null);
          const label = () => {
            const only = single();
            if (only) {
              const preview = plainPreview(only.root_preview || only.latest_preview);
              return t("group.threads.offscreen.one", { preview });
            }
            return t("group.threads.offscreen.other", { count: list().length });
          };
          return (
            <div class="chat__offscreen-threads" data-offscreen-unread-threads="true">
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
            </div>
          );
        })()}
      </Show>
      <MessageTimeline
        timeline={timeline}
        identity={identity}
        status={status}
        view={{
          emptyOnboarding: emptyOnboarding(),
          emptyAvatarCue: vermilionMotion.emptyCue(),
          fold: foldController,
          playback: audioPlayback,
          deploymentCredit: quotaStatus()?.deployment_credit ?? null,
          hasDeploymentModels: hasDeploymentModels(),
          deploymentModelBlocked: activeDeploymentModelBlocked(),
          quotaBannerShown: visibleQuotaBanner()?.key.startsWith("credit-") ?? false,
          billingSupportUrl: quotaStatus()?.deployment_credit?.billing_support_url ?? null,
          modelReadiness: modelReadiness(),
          modelsLoaded: modelsLoaded(),
          voiceActive: voiceActive(),
          composerStop: composerStop() && !unavailable(),
          justConnected: justConnected(),
          activeThread: threadId(),
          waitingThreadIds: waitingThreadIds(),
          unreadAfterSeq: ports.session.openReadSeq() ?? null,
          privateOwnBot: privateOwnBot(),
          allowPersonalProviders: allowPersonalProviders() === true,
          personalModelDisabled: personalModelDisabled(),
          canSwitchModel: canSwitchModel(),
          threadSummaries: summaries(),
          tasks: tasks(),
          titles: taskTitles(),
          waitingByThread: threadWaitingByThread(),
          liveTaskOf: ports.team.group() ? undefined : (taskId) => chatRefTasks()[taskId] ?? null,
          canTrackFromChat: hasTrackTargetsFromChat(),
          hideReply: ports.team.group()?.archived === true,
          codingAction: codingActionForMessage,
          codingThread,
          activities: ports.team.group() ? streamActivities() : ports.session.activities(),
        }}
        actions={{
          onSend: sendFromView,
          onOpenPage: showPage,
          onSuggest: (text) => {
            composer.edit(text);
            composer.focus();
          },
          onPrompt: composer.appendPrompt,
          onQuoteSelection:
            !ports.team.group() && !unavailable() && ports.session.onQuote
              ? composer.quoteSelection
              : undefined,
          onReply: (message) => {
            if (ports.team.group()) openThread(message.thread_id ?? message.id, true);
            else composer.replyTo(message);
          },
          onOpenThread: openThread,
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
              void loadTasks(group.id);
              void loadThreads(group.id);
            }
          },
        }}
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
    closeThread();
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

  const activeTaskCount = createMemo(
    () => tasks().filter((task) => task.state !== "canceled").length,
  );
  const hasGroupThreads = createMemo(() => summaries().length > 0 || streamMessages().length > 0);
  const hasWaitingGroupThread = createMemo(
    () => threadWaitingByThread().size > 0 || waitingThreadIds().size > 0,
  );
  const groupSwitchShown = () =>
    showGroupViewSwitch({
      hasThreads: hasGroupThreads(),
      hasTasks: activeTaskCount() > 0,
      groupView: groupView(),
    });
  const mobileGroupViewItems = () =>
    groupViewItems({
      hasTasks: activeTaskCount() > 0,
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
        state: "draft",
        ...(inferred !== "" ? { title: inferred } : {}),
        assignee: soleAssignee,
        tags: [],
        needs: [],
      });
      if (chatDisposed || ports.team.group()?.id !== groupId) return;
      void loadTasks(groupId);
      void loadThreads(groupId);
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
      void loadTasks(groupId);
      void loadThreads(groupId);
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
      void loadTasks(group.id);
      void loadThreads(group.id);
    }
    if (result.message !== "") openThread(result.message);
  }

  function restoreRecordedOverlay(conversationId: string, retiring: boolean) {
    const initial = retiring ? null : recordedOverlay(conversationId);
    if (initial === null || currentOverlay !== null) return;
    if (isReader(initial) && initial.thread) {
      showOverlay({ kind: "thread", thread: initial.thread });
    }
    showOverlay(initial);
  }

  createEffect(
    () => [ports.session.conversationId(), ports.chrome.retiring() === true] as const,
    ([conversationId, retiring]) => restoreRecordedOverlay(conversationId, retiring),
  );

  // The window can become a narrow workspace (or the reverse) while a Thread
  // or reader is open. Give already-open overlays their own Back steps when
  // the workspace becomes compact, in stack order, so Web Back visits each
  // surface before the Chat closes. An earlier overlay may already have its
  // step from the phone; only the missing suffix is pushed.
  createEffect(
    () => compactThread(),
    (compact, previous) => {
      if (previous === undefined || !compact || overlayClosing || overlayStack.length === 0) {
        return;
      }
      const recorded = recordedOverlay(ports.session.conversationId());
      let recordedAt = -1;
      if (recorded) {
        for (let index = overlayStack.length - 1; index >= 0; index -= 1) {
          if (sameOverlay(overlayStack[index] ?? null, recorded)) {
            recordedAt = index;
            break;
          }
        }
      }
      for (const overlay of overlayStack.slice(recordedAt + 1)) {
        history.pushState({ ...(history.state ?? {}), nehaOverlay: overlay }, "");
      }
    },
  );

  onSettled(() => {
    const onPopState = () => {
      if (ports.chrome.retiring()) return;
      overlayClosing = false;
      const next = recordedOverlay(ports.session.conversationId());
      if (sameOverlay(next, currentOverlay)) return;
      const previous = currentOverlay;
      // A Canvas may sit over any conversation view, Thread, or reader. Back
      // closes only the Canvas and leaves the surface beneath it untouched;
      // Forward opens it again without rebuilding that surface.
      if (previous?.kind === "canvas") {
        overlayClosers.pop()?.();
        overlayStack.pop();
        currentOverlay = next;
        const beneath = overlayStack.at(-1) ?? null;
        if (next !== null && (beneath === null || !sameOverlay(beneath, next))) {
          showOverlay(next);
        }
        return;
      }
      if (next?.kind === "canvas") {
        showOverlay(next);
        return;
      }
      // Keep the Thread mounted beneath its reader on Back and Forward.
      if (isReader(next) && previous?.kind === "thread") {
        showOverlay(next);
        return;
      }
      overlayClosers.pop()?.();
      overlayStack.pop();
      currentOverlay = next;
      if (next?.kind === "thread" && isReader(previous)) return;
      if (next !== null) showOverlay(next);
    };
    window.addEventListener("popstate", onPopState);
    return () => window.removeEventListener("popstate", onPopState);
  });

  // This machine's Local Computer is the Local Space's execution environment.
  // When it is offline, name the fact and offer the one repair the shell has;
  // the machine card remains the primary surface when the panel is visible.
  const [reconnectingLocal, setReconnectingLocal] = createSignal(false);
  const [localLink, setLocalLink] = createSignal<LocalComputerLink | null>(null);
  // Bumped by every shell event and read answer, so an older status read never
  // overwrites a newer pairing state.
  let localLinkReply = 0;
  const localLinkBridge = () => (localSpacePage() ? spacePageBridge() : null);
  const applyLocalLink = (phaseValue: unknown, messageValue: unknown) => {
    const phase = linkPhase(phaseValue);
    if (phase === null) return;
    const normalized = LOCAL_CONNECTED_PHASES.has(phase) ? "connected" : phase;
    setLocalLink({
      phase: normalized,
      message: normalized === "connected" ? null : linkMessage(messageValue),
    });
    if (normalized === "connected") {
      const refresh = ports.workspace.onRefreshComputers;
      if (refresh) void Promise.resolve(refresh()).catch(() => {});
    }
  };
  const readLocalComputerStatus = (bridge = localLinkBridge()): void => {
    const read = bridge?.localComputerStatus;
    if (!read) return;
    const version = ++localLinkReply;
    void read()
      .then((status) => {
        if (version !== localLinkReply || !status || typeof status !== "object") return;
        localLinkReply += 1;
        if (status.online === true) applyLocalLink("connected", null);
        else if (LOCAL_CONNECTED_PHASES.has(status.phase)) {
          // The pairing record may hold a stale online phase while the daemon
          // is gone; connectivity is the online flag, not the word.
          applyLocalLink("offline", status.message);
        } else applyLocalLink(status.phase ?? "offline", status.message);
      })
      .catch(() => {});
  };
  createEffect(
    () => localLinkBridge(),
    (bridge) => {
      if (!bridge) {
        localLinkReply += 1;
        setLocalLink(null);
        return;
      }
      const read = bridge.localComputerStatus;
      const subscribe = bridge.onLocalComputerState;
      if (!read && !subscribe) {
        localLinkReply += 1;
        setLocalLink(null);
        return;
      }
      if (read) readLocalComputerStatus(bridge);
      if (subscribe) {
        const stop = subscribe((state) => {
          if (!state || typeof state !== "object") return;
          localLinkReply += 1;
          applyLocalLink(state.phase, state.message);
        });
        return () => {
          localLinkReply += 1;
          stop?.();
        };
      }
      return () => {
        localLinkReply += 1;
      };
    },
  );
  // Once the server's refreshed Computer record says Online, forget the shell
  // transition: a later drop must earn the reconnect surface again.
  createEffect(
    () => [localLink()?.phase, ports.session.computer()?.online === true] as const,
    ([phase, online]) => {
      if (online && phase === "connected") setLocalLink(null);
    },
  );
  const isThisMachineComputer = (computer: Computer | null | undefined) => {
    if (computer === null || computer === undefined || computer.kind !== "local") return false;
    if (!localSpacePage()) return false;
    const id = ports.session.localComputerId();
    return (id !== null && id !== undefined && computer.id === id) || computer.space === true;
  };
  const localComputerOffline = createMemo(() => {
    const computer = ports.session.computer();
    return computer !== null && !computer.online && isThisMachineComputer(computer);
  });
  const localLinkConnected = () =>
    localLink()?.phase === "connected" && localLink()?.message === null;
  // A refusal that named this machine's Local Computer is stale once the
  // shell reports it connected or the refreshed Computer list says it is
  // online. Remember the dismissed sentence so a later drop does not revive
  // the same old failure until a new error replaces it.
  let dismissedOfflineError: string | null = null;
  const offlineErrorIsStale = () => {
    const error = ports.workspace.error();
    if (!error || !failureLooksLikeOfflineComputer(error)) return false;
    const computer = ports.session.computer();
    if (!computer || !isThisMachineComputer(computer)) return false;
    if (computer.name && !error.includes(computer.name)) return false;
    return computer.online === true || localLinkConnected();
  };
  const shownError = () => {
    const error = ports.workspace.error();
    if (error === null || error === undefined) {
      dismissedOfflineError = null;
      return null;
    }
    if (offlineErrorIsStale()) {
      dismissedOfflineError = error;
      return null;
    }
    if (dismissedOfflineError === error) return null;
    dismissedOfflineError = null;
    return error;
  };
  // Only the composer-owned error is kept out of the Banner. A failed workspace
  // read still shows its own retry Banner.
  const bannerError = () => (composerOwnsError() ? null : shownError());
  // When the Space reports a sync/subscription error or the conversation has
  // not loaded, offer a lossless cache-clearing reload directly on the banner.
  const [reloadingApp, setReloadingApp] = createSignal(false);
  const [reloadAppFailed, setReloadAppFailed] = createSignal(false);
  const canReloadFromBanner = () =>
    !ports.workspace.readFailed() &&
    bannerError() !== null &&
    (!ports.session.conversationLoaded() || ports.workspace.syncError() === true);
  createEffect(
    () => [ports.session.conversationId(), ports.workspace.error(), canReloadFromBanner()] as const,
    () => {
      setReloadAppFailed(false);
    },
  );
  async function reloadFromBanner(): Promise<void> {
    if (reloadingApp()) return;
    setReloadingApp(true);
    setReloadAppFailed(false);
    const started = await (ports.workspace.onReloadApp ?? resetAndReloadApp)();
    if (!started) {
      setReloadingApp(false);
      setReloadAppFailed(true);
    }
  }
  const canReconnectLocal = () =>
    localSpacePage() && typeof spacePageBridge()?.retryLocalComputer === "function";
  // Only a Chat failure that names this computer gets the reconnect surface;
  // a Provider error while this computer happens to be offline keeps its own
  // explanation, and an idle Chat stays quiet.
  const thisComputerId = () =>
    localComputerOffline() ? (ports.session.computer()?.id ?? null) : null;
  const chatBlockedByThisComputer = createMemo(() => {
    if (!localComputerOffline()) return false;
    if (failureLooksLikeOfflineComputer(ports.workspace.error())) return true;
    const activity = ports.session.activity();
    return (
      activity !== null &&
      failureLooksLikeOfflineComputer(runFailure(activity)) &&
      offlineFailureBelongsToComputer(activity, ports.session.computer()?.id, thisComputerId())
    );
  });
  const showReconnectBanner = () => chatBlockedByThisComputer() && canReconnectLocal();
  const localLinkConnecting = () => {
    const link = localLink();
    return link !== null && link.message === null && LOCAL_CONNECTING_PHASES.has(link.phase);
  };
  const offlineBannerText = () => {
    const link = localLink();
    return link?.message != null
      ? `${t("chat.computerOffline")} ${link.message}`
      : t("chat.computerOffline");
  };
  async function reconnectLocalComputer() {
    const bridge = localLinkBridge();
    const retry = bridge?.retryLocalComputer;
    if (!retry || reconnectingLocal()) return;
    setReconnectingLocal(true);
    setLocalLink({ phase: "connecting", message: null });
    const version = ++localLinkReply;
    try {
      const answer = await retry();
      if (version !== localLinkReply) return;
      if (answer?.cancelled) {
        setLocalLink(null);
      } else if (answer && answer.ok !== true) {
        setLocalLink({ phase: "failed", message: linkMessage(answer.message) });
      } else if (answer?.ok === true) {
        if (typeof bridge?.onLocalComputerState === "function") {
          // Keep the calm connecting state until the shell's terminal event.
        } else if (typeof bridge?.localComputerStatus === "function") {
          // An older shell reports no follow-up event; read its status once.
          readLocalComputerStatus(bridge);
        } else {
          // The oldest shell has neither status read nor event; refresh the
          // Computer list so the Space's own record answers.
          setLocalLink(null);
          const refresh = ports.workspace.onRefreshComputers;
          if (refresh) void Promise.resolve(refresh()).catch(() => {});
        }
      }
    } catch (reason) {
      if (version !== localLinkReply) return;
      setLocalLink({
        phase: "failed",
        message: linkMessage(reason instanceof Error ? reason.message : null),
      });
    } finally {
      setReconnectingLocal(false);
    }
  }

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
            taskCount={activeTaskCount()}
            hasThreads={hasGroupThreads()}
            unreadThreadCount={unreadThreadList().length}
            hasWaitingThread={hasWaitingGroupThread()}
            canvasOpen={canvasOpen()}
            onCanvasToggle={openCanvas}
            onRestoreGroup={ports.team.onRestoreGroup ? restoreArchivedGroup : undefined}
            onJumpToWait={() => timeline.jumpToWait()}
            canJumpToWait={() => timeline.hasWaitTarget()}
            audioPlayback={audioPlayback}
            firstRunWelcome={firstRunWelcome()}
            narrowColumn={chatNarrow()}
            onOpenMembers={openMembers}
            onGroupAction={openGroupAction}
            onExportGroup={ports.team.group() ? () => void exportActiveGroup() : undefined}
            exportBusy={exportBusy()}
          />
          <Show when={ports.team.group() && groupPhone() && groupSwitchShown()}>
            <div class="chat__group-views">
              <SegmentedControl<GroupMainView>
                class="chat__group-views-switch"
                label={t("group.view.switch")}
                value={groupView()}
                items={mobileGroupViewItems()}
                onChange={(next) => chooseGroupView(next)}
              />
            </div>
          </Show>
          <Show
            when={
              (!ports.team.group() || !groupPhone()) && coding.hostDirectory().active.length > 0
            }
          >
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
          <Show
            when={
              !showReconnectBanner() &&
              ((modelReadiness() !== "needs_setup" &&
                (bannerError() || ports.workspace.readFailed())) ||
                groupNotifications.errorText() ||
                exportError() ||
                tasksError())
            }
          >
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

          <Show when={showReconnectBanner() && !localLinkConnected()}>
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

          <Show when={visibleQuotaBanner()}>
            {(banner) => (
              <Banner
                tone={banner().tone ?? "info"}
                role="status"
                class="banner--inchat chat__quota-banner"
                onDismiss={() => setDismissedQuotaKey(banner().key)}
                dismissLabel={t("chat.quotaBanner.dismiss")}
                action={
                  <>
                    <Show when={banner().actionKind === "switch_model"}>
                      <Button variant="quiet" size="sm" onClick={switchUnavailableModel}>
                        {t("chat.quotaBanner.switchModel")}
                      </Button>
                    </Show>
                    <Show when={banner().actionKind === "connect_provider"}>
                      <Button
                        variant="quiet"
                        size="sm"
                        onClick={() => ports.actions.onOpenModelsSettings?.()}
                      >
                        {t("chat.quotaBanner.connectProvider")}
                      </Button>
                    </Show>
                    <Show when={banner().actionKind === "connect_personal"}>
                      <Button
                        variant="quiet"
                        size="sm"
                        onClick={() => ports.actions.onOpenPersonalModelsSettings?.()}
                      >
                        {t("chat.quotaBanner.connectPersonal")}
                      </Button>
                    </Show>
                    <Show when={banner().billingUrl}>
                      {(url) => (
                        <Button variant="link" size="sm" href={url()}>
                          {t("chat.quotaBanner.openBilling")}
                        </Button>
                      )}
                    </Show>
                    <Show when={banner().supportUrl}>
                      {(url) => <CreditSupportLink href={url()} label={banner().supportLabel} />}
                    </Show>
                  </>
                }
              >
                <span class="chat__quota-text">{banner().text}</span>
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
                    <div class="chat__group-board-bar">
                      <Button
                        ref={(element) => {
                          boardFilterTrigger = element;
                        }}
                        variant={
                          boardFilterOpen() || taskFilterActive(boardFilter()) ? "primary" : "quiet"
                        }
                        size="sm"
                        icon="filter"
                        ariaExpanded={boardFilterOpen()}
                        onClick={() => setBoardFilterOpen((open) => !open)}
                      >
                        {taskFilterActive(boardFilter())
                          ? t("task.filter.active")
                          : t("task.filter.entry")}
                      </Button>
                      <Show when={canPostGroup(group(), ports.workspace.account())}>
                        <Button
                          variant="primary"
                          size="sm"
                          icon="plus"
                          onClick={() => setTaskForm({ mode: "create" })}
                        >
                          {t("task.create")}
                        </Button>
                      </Show>
                    </div>
                    <BoardTaskFilter
                      tasks={tasks()}
                      bots={ports.team.bots() ?? []}
                      deletedBots={group().deleted_bots}
                      filter={boardFilter()}
                      open={boardFilterOpen()}
                      onOpenChange={setBoardFilterOpen}
                      onFilterChange={setBoardFilter}
                      onFilterCleared={() =>
                        focusTaskFilterAfterClear(boardFilterPanel, boardFilterTrigger)
                      }
                      panelRef={(element) => {
                        boardFilterPanel = element;
                      }}
                    />
                    <div class="chat__group-board-lanes">
                      <BoardTaskLanes
                        tasks={tasks()}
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
                        onFilterChange={setBoardFilter}
                        onFilterCleared={() =>
                          focusTaskFilterAfterClear(boardFilterPanel, boardFilterTrigger)
                        }
                        onOpen={(task) => openThread(task.thread, false, true)}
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
                        onSetReady={(task) => void setGroupTaskReady(task)}
                        onTaskChanged={() => {
                          void loadTasks(group().id);
                          void loadThreads(group().id);
                        }}
                      />
                    </div>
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
                    threads={threadView().threads}
                    tasks={tasks()}
                    loaded={threadView().loaded}
                    loading={threadView().loading}
                    error={threadView().error}
                    onRetry={() => void loadThreads(group().id)}
                    onOpen={openThread}
                    waitingByThread={threadWaitingByThread()}
                    codingThread={codingThread}
                    activeThreadId={threadId()}
                    accountId={ports.workspace.account().id}
                    drafts={ports.session.threadDrafts()}
                    unreadThreads={ports.session.unreadThreads()}
                    onMarkAllRead={
                      ports.session.onMarkAllThreadsRead()
                        ? () => ports.session.onMarkAllThreadsRead()?.(group().id)
                        : undefined
                    }
                  />
                </Loading>
              </section>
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
                    class={`chat__group-composer${
                      threadId() !== null && ports.team.group()
                        ? " chat__group-composer--hidden"
                        : ""
                    }`}
                    inert={threadId() !== null && ports.team.group() !== null}
                  >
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
                    summaries={summaries()}
                    tasks={tasks()}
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
                        void loadTasks(group.id);
                        void loadThreads(group.id);
                      }
                    }}
                    onClose={closeThread}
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
      </section>
    </ChatViewProvider>
  );
}
