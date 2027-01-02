import {
  createEffect,
  createMemo,
  createSignal,
  createTrackedEffect,
  createUniqueId,
  For,
  onCleanup,
  onSettled,
  Show,
  untrack,
} from "solid-js";
import { BotAvatar } from "@/entities/bot";
import { FileLightbox, fileThumbUrl, isSafeRasterImage } from "@/entities/file";
import type {
  AttentionEntry,
  ChatStatus,
  Group,
  GroupApproval,
  GroupRunSummary,
  InFlightMode,
  Message,
  MessageRoute,
  QuestionView,
  RunActivity,
  RunProgress,
  SendOptions,
  TaskStatusEntryHydration,
  TaskStatusHydration,
  TaskView,
  ThreadSummary,
  VaultRequest,
} from "@/shared/api";
import { unpackMessagePage } from "@/shared/api";
import { locale, t } from "@/shared/i18n";
import { botStateOf } from "@/shared/lib/bots";
import {
  cardSummary,
  isTerminalTaskState,
  type WorkProgressState,
  workPlanSummaryFromPlan,
  workProgressEntryVisible,
  workProgressStateOf,
} from "@/shared/lib/chat";
import { type CodingScope, createProcessList } from "@/shared/lib/computers";
import {
  assignableBots,
  buildThreadLink,
  cleanTaskTitleText,
  compareWaitingEntries,
  groupThreadRunSignals,
  groupWaitingForMe,
  inferThreadTaskTitle,
  planPlainGroupReady,
  resolveTaskLiveInfo,
  spaceExternalOrigin,
  taskBotOwner,
  taskExecutor,
  taskPermissions,
} from "@/shared/lib/domain";
import { isAccessLost, localizedFailureCopy, messageFor } from "@/shared/lib/errors";
import { plainPreview, timeOfDay } from "@/shared/lib/format";
import { createMediaQuery, createNowTicker } from "@/shared/lib/interaction";
import { type HistoryNavOrigin, readHistoryNavOrigin } from "@/shared/lib/navigation";
import { compareSeq } from "@/shared/lib/primitives";
import Avatar from "@/shared/ui/Avatar";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import CopyLinkFeedback, { createCopyLinkFeedback } from "@/shared/ui/CopyLinkFeedback";
import DialogShell from "@/shared/ui/DialogShell";
import IconButton from "@/shared/ui/IconButton";
import { MenuItem, MenuPanel } from "@/shared/ui/Menu";
import { WorkProgressDockBar, WorkProgressPanel } from "@/shared/ui/WorkProgress";
import {
  parseTaskDetailCardInput,
  parseTaskListCardInput,
  sanitizeTaskStatusText,
  TASK_DETAIL_CARD_KIND,
  TASK_LIST_CARD_KIND,
  TASK_REF_CARD_KIND,
  taskListCardHasEmptyItems,
  taskRefCardReference,
} from "@/widgets/answer-cards";
import { BackgroundProcessPill, CodingSummaryBar } from "@/widgets/background-processes";
import { DeferredWakeBar } from "@/widgets/deferred-wake";
import { TaskCardMenu, TaskStateHistoryBody, taskMenuActionCount } from "@/widgets/task-lanes";
import { createActiveWorkController } from "../model/activeWork";
import { appContextKey } from "../model/appContext";
import { attentionId } from "../model/attention";
import { canManageGroup, canPostGroup } from "../model/groupAuthority";
import { mergeRefreshedMessages, messageFiles, prependEarlierMessages } from "../model/messages";
import { createNextPromptController } from "../model/nextPrompt";
import { maxSeq } from "../model/readState";
import { canReadRun } from "../model/runAccess";
import { runAlreadySettled } from "../model/runRuntime";
import { stopSubagent } from "../model/runtime";
import type { ThreadCache } from "../model/threadCache";
import { threadForEntry } from "../model/threadWaiting";
import {
  type BackgroundWorkItem,
  canStopBackground,
  createWorkStopController,
  liveBackground,
} from "../model/workStop";
import CodingOverlays from "./chat/CodingOverlays";
import Composer from "./chat/Composer";
import { codingDirectoryOptions, codingMessageAction, createCodingState } from "./chat/coding";
import { ChatViewProvider, useChatView } from "./chat/context";
import GroupMentionText from "./chat/GroupMentionText";
import { createChatIdentity } from "./chat/identity";
import MessageTimeline, {
  type MessageTimelineActions,
  type MessageTimelineView,
} from "./chat/MessageTimeline";
import type { ChatViewProps } from "./chat/props";
import { createChatStatus } from "./chat/status";
import TimelineReturns from "./chat/TimelineReturns";
import { createChromeDepth } from "./chat/useChromeDepth";
import {
  type ComposerContextKeep,
  type ComposerContextSlot,
  createComposer,
  isAttachmentSizeError,
} from "./chat/useComposer";
import { createMessageTimeline } from "./chat/useMessageTimeline";
import { WaitJumpButton, type WaitJumpSummary } from "./chat/WaitJump";
import { createWaitCardVisibility } from "./chat/waitVisibility";
import QuestionDock from "./QuestionDock";
import ThreadTaskNotice from "./ThreadTaskNotice";
import ThreadTaskStatus from "./ThreadTaskStatus";
import { compensateStreamPosition, readStreamPosition, type StreamPosition } from "./threadScroll";
import { threadTaskPresentation } from "./threadTaskPresentation";
import "./ThreadView.css";

type ThreadViewProps = {
  group: Group;
  thread: string;
  // The runtime-owned Thread snapshots; absent in isolated view tests.
  threadCache?: ThreadCache;
  summaries: ThreadSummary[];
  tasks: TaskView[];
  titles?: Record<string, string>;
  onEditTask: (task: TaskView, options?: { thenSetReady?: boolean }) => void;
  onTaskChanged: () => void;
  onClose: () => void;
  // The Thread's own Back (phone <, desktop external ←): steps history back
  // to the screen the reader came from.
  onBackToOrigin?: () => void;
  // Desktop ×: closes the Thread locally and stays in the Group.
  onCloseToGroup?: () => void;
  // Phone Up channel: opens the Group's own view as a new step.
  onGoToGroup?: () => void;
  onOpenPage: (page: string) => void;
  onRefreshThreads?: () => Promise<ThreadSummary[] | null>;
  // True when opened from the Group's Board view so the Back label reflects it.
  openedFromBoard?: boolean;
  onRestoreGroup?: () => Promise<string | null>;
  restoringGroup?: boolean;
  restoreGroupError?: string | null;
  // A request to put the keyboard in the composer, raised by the arrow the
  // reader pressed or a notification. Opening a Thread to read never raises it.
  focusRequest?: number;
  // A one-shot request to scroll to and focus a specific Thread Message once
  // the Thread's messages have loaded (e.g. returning from a coding chat opened
  // from the Group view).
  locateMessage?: { thread: string; message: string; seq: number } | null;
  onLocateMessageHandled?: (seq: number) => void;
  // A Group-row or attention-list jump into this Thread: reveal the approval
  // stack entry, then scroll and focus the Card container.
  focusWait?: {
    thread: string;
    id: string;
    kind: AttentionEntry["kind"];
    seq: number;
  } | null;
  onFocusWaitHandled?: (seq: number) => void;
  // Stacked full-width Thread layout (phone or narrow desktop container):
  // replaces beside-Group chrome (expand/close buttons, inline Track button)
  // with Back navigation and overflow actions, without activating phone-only
  // DOM such as the folded origin bar or tap action sheets.
  compact?: boolean;
  // Desktop layout: false keeps the Thread beside the Group; true expands it
  // over the conversation and leaves a narrow Group edge to return through.
  wide?: boolean;
  onToggleWide?: () => void;
  // The visit-local reply parts this Thread carries, kept in the Group view so
  // a replacement Thread view hears an older view's async send settle.
  threadComposerState?: () => ComposerContextSlot | undefined;
  onThreadComposerPublish?: NonNullable<ComposerContextKeep["publish"]>;
  onThreadComposerRelease?: ComposerContextKeep["release"];
  threadUploadSignal?: () => AbortSignal;
  // Tells the parent Group view when this Thread composer owns the shell's
  // current upload/413 error so the parent Banner does not duplicate it.
  onComposerErrorOwned?: (owned: boolean) => void;
};

type TaskStateTransition = NonNullable<TaskView["state_history"]>[number];

function canStopGroupRun(run: GroupRunSummary, owned: ReadonlySet<string>): boolean {
  return run.can_stop !== undefined ? run.can_stop : owned.has(run.run);
}

// One Group Thread, opened from Stream, Threads, or a new Thread send. It uses
// the Chat's own timeline and composer so Files, Pages, Apps, Cards, Approvals,
// Questions, identities, and Handoffs keep the same rendering and authority.
export default function ThreadView(props: ThreadViewProps) {
  const view = useChatView();
  const initialCached = untrack(() => props.threadCache?.getThread(props.group.id, props.thread));
  const [messages, setMessages] = createSignal<Message[]>(initialCached?.messages ?? []);
  const [hasEarlier, setHasEarlier] = createSignal(initialCached?.hasEarlierMessages ?? false);
  const [olderCursor, setOlderCursor] = createSignal<string | null>(
    initialCached?.olderCursor ?? null,
  );
  const [loadingEarlier, setLoadingEarlier] = createSignal(false);
  const [loading, setLoading] = createSignal(initialCached === undefined);
  const [loaded, setLoaded] = createSignal(initialCached !== undefined);
  const [error, setError] = createSignal<string | null>(null);
  const [fallbackDraft, setFallbackDraft] = createSignal("");
  const [fallbackEdits, setFallbackEdits] = createSignal(0);
  const [sending, setSending] = createSignal(false);
  const [sendError, setSendError] = createSignal<string | null>(null);
  const [taskBusy, setTaskBusy] = createSignal(false);
  const [taskActionError, setTaskActionError] = createSignal<string | null>(null);
  const [archiveBusy, setArchiveBusy] = createSignal(false);
  const [localArchived, setLocalArchived] = createSignal<boolean | null>(null);
  const [historyOpen, setHistoryOpen] = createSignal(false);
  const [taskHistory, setTaskHistory] = createSignal<TaskStateTransition[] | null>(null);
  const [taskHistoryLoading, setTaskHistoryLoading] = createSignal(false);
  const [taskHistoryError, setTaskHistoryError] = createSignal<string | null>(null);
  const [threadTaskStatus, setThreadTaskStatus] = createSignal<
    Record<string, TaskStatusEntryHydration>
  >({});
  const [threadTaskStatusCovered, setThreadTaskStatusCovered] = createSignal<ReadonlySet<string>>(
    new Set(),
  );
  let threadTaskStatusGeneration = 0;
  let threadTaskStatusTimer: ReturnType<typeof setTimeout> | null = null;
  // Snapshot of this Thread's prior read cursor when opened so the timeline can
  // draw the "New since last visit" divider even after `onMarkThreadRead` clears
  // the live unread state.
  const [initialReadSeq, setInitialReadSeq] = createSignal<string | null>(null);
  let lastMarkedKey = "";
  let threadRoot: HTMLElement | undefined;
  let generation = 0;
  let visitGeneration = 0;
  let disposed = false;
  let loadingInFlight = false;
  let reloadPending = false;
  let historyKey = "";
  let historyGeneration = 0;
  let streamElement: HTMLElement | undefined;
  let streamObserver: ResizeObserver | undefined;
  let streamPosition: StreamPosition = { scrollTop: 0, clientHeight: 0, scrollHeight: 0 };
  const [conversationEl, setConversationEl] = createSignal<HTMLElement>();
  const [dockEl, setDockEl] = createSignal<HTMLDivElement>();
  const [composerStop, setComposerStop] = createSignal(false);
  const now = createNowTicker();
  const threadMenuId = createUniqueId();
  const identity = createChatIdentity({
    get account() {
      return view.workspace.account();
    },
    get bot() {
      return view.team.bot();
    },
    get chat() {
      return view.team.chat();
    },
    get group() {
      return props.group;
    },
    get bots() {
      return view.team.bots();
    },
    get users() {
      return view.workspace.users();
    },
  });
  const summary = createMemo(() =>
    props.summaries.find((known) => known.thread.id === props.thread),
  );
  const viewerIsAdmin = () => {
    const account = view.workspace.account();
    return account.role === "owner" || account.role === "admin";
  };
  const localizedPreview = (raw: string) => {
    const copy = localizedFailureCopy(raw, undefined, locale(), viewerIsAdmin());
    return copy === null ? raw : t(copy.key, copy.params);
  };
  const connectionUncertain = () => view.session.connectionUncertain?.() === true;
  const threadStatus = (): ChatStatus => {
    const recorded = summary()?.status ?? "idle";
    return connectionUncertain() && recorded === "working" ? "idle" : recorded;
  };
  const background = () => summary()?.background ?? [];
  const ownedThreadRuns = createMemo(() => {
    const viewer = view.workspace.account().id;
    const owned = new Set<string>();
    for (const message of messages()) {
      if (message.author.kind !== "user" || message.author.id !== viewer) continue;
      if (message.run) owned.add(message.run);
      for (const run of message.runs ?? []) owned.add(run);
    }
    return owned;
  });
  const threadActiveMainRuns = createMemo(() => {
    const owned = ownedThreadRuns();
    const runs: string[] = [];
    const seen = new Set<string>();
    for (const run of props.group.active_runs ?? []) {
      if (run.thread_id !== props.thread) continue;
      if (run.status !== "running" && run.status !== "waiting") {
        continue;
      }
      if (!canStopGroupRun(run, owned)) continue;
      if (seen.has(run.run)) continue;
      seen.add(run.run);
      runs.push(run.run);
    }
    return runs;
  });
  // Another member's main Run can be live in this Thread without offering this
  // reader Stop. A phone hides the header status, so the stream needs this
  // read-only cue; a queued Run is not "Working".
  const hasOtherMemberMainRunning = createMemo(() => {
    if (view.chrome.mobile() !== true || connectionUncertain()) return false;
    const owned = ownedThreadRuns();
    return (props.group.active_runs ?? []).some(
      (run) =>
        run.thread_id === props.thread && run.status === "running" && !canStopGroupRun(run, owned),
    );
  });
  async function refreshThreadBackground(): Promise<readonly BackgroundWorkItem[]> {
    // Only this Thread's summary matters here, so the refresh reads it by id
    // instead of pulling the Group's whole directory.
    const answer = await view.workspace.commands.command("group_threads_list", {
      group: props.group.id,
      threads: [props.thread],
      archived: "include",
    });
    if (!Array.isArray(answer)) throw new Error("Thread background refresh failed");
    return liveBackground(answer.find((entry) => entry.thread.id === props.thread)?.background);
  }
  const workStop = createWorkStopController({
    stopSubagent: (subagent) => stopSubagent(view.workspace.commands, subagent),
    scopeKey: () => `${props.group.id}/${props.thread}`,
    background: () => summary()?.background,
    mainRuns: threadActiveMainRuns,
    stopMain: async (run) => {
      try {
        await view.workspace.commands.command("run_stop", { run });
        return true;
      } catch (reason) {
        if (runAlreadySettled(reason)) {
          if (!canStopBackground(summary()?.background, true)) {
            void props.onRefreshThreads?.();
          }
          return true;
        }
        return false;
      }
    },
    refresh: refreshThreadBackground,
  });
  const draft = () => view.session.threadDrafts()?.[props.thread] ?? fallbackDraft();
  const edits = () => view.session.threadDraftEdits()?.[props.thread] ?? fallbackEdits();
  function writeDraft(text: string, edited = false) {
    if (view.session.threadDrafts() !== undefined) {
      if (edited) view.session.onThreadEdit?.(props.thread, text);
      else view.session.onThreadDraft?.(props.thread, text);
      return;
    }
    setFallbackDraft(text);
    if (edited) setFallbackEdits((count) => count + 1);
  }

  const boundTask = createMemo(
    () =>
      props.tasks.find(
        (task) => task.thread === props.thread || task.root_message === props.thread,
      ) ?? null,
  );
  const boundTaskPermissions = createMemo(() => {
    const task = boundTask();
    if (task === null) return null;
    return taskPermissions({
      kind: "group",
      group: props.group,
      task,
      account: view.workspace.account(),
      botOwner: taskBotOwner(task, view.team.bots() ?? []),
    });
  });
  const knownServerArchived = (): boolean | null => {
    const currentSummary = summary();
    const currentTask = boundTask();
    if (currentSummary === undefined && currentTask === null) return null;
    return currentSummary?.thread.archived_at != null || currentTask?.archived_at != null;
  };
  const isArchived = () => localArchived() ?? knownServerArchived() === true;
  createEffect(knownServerArchived, (next, previous) => {
    if (next !== null && previous !== undefined && next !== previous) {
      setLocalArchived(null);
    }
  });
  const canRestoreArchivedThread = () => {
    if (props.group.archived === true) return false;
    const account = view.workspace.account();
    return canPostGroup(props.group, account) || canManageGroup(props.group, account);
  };
  const canArchiveThread = () => {
    if (props.group.archived === true || isArchived()) return false;
    if (boundTask() !== null) return boundTaskPermissions()?.canArchive === true;
    const thread = summary()?.thread;
    if (!thread) return false;
    if (summary()?.status === "working" || summary()?.status === "waiting") return false;
    const account = view.workspace.account();
    const mayManage = canManageGroup(props.group, account);
    const mayPost = canPostGroup(props.group, account);
    return (
      mayManage || (mayPost && thread.author.kind === "user" && thread.author.id === account.id)
    );
  };
  createEffect(
    () => [props.group.id, props.thread] as const,
    () => {
      setLocalArchived(null);
    },
  );
  async function setThreadArchived(archived: boolean) {
    if (archiveBusy()) return;
    setArchiveBusy(true);
    setTaskActionError(null);
    try {
      await view.workspace.commands.command("thread_archive", {
        chat: props.group.id,
        thread: props.thread,
        archived,
      });
      setLocalArchived(archived);
      props.onTaskChanged();
    } catch (reason) {
      setTaskActionError(messageFor(reason));
    } finally {
      setArchiveBusy(false);
    }
  }

  const canQuickTrackThread = () =>
    boundTask() === null &&
    !isArchived() &&
    props.group.archived !== true &&
    canPostGroup(props.group, view.workspace.account());

  async function quickTrackThread() {
    if (!canQuickTrackThread() || taskBusy()) return;
    const currentVisit = visitGeneration;
    setTaskBusy(true);
    setTaskActionError(null);
    try {
      const root =
        messages().find((message) => message.id === props.thread) ??
        view.session.messages().find((message) => message.id === props.thread);
      const rawTitle = root !== undefined ? root.text : (summary()?.thread.preview ?? "");
      const inferred =
        root !== undefined
          ? inferThreadTaskTitle(root, messages(), t("task.fromAttachment"))
          : cleanTaskTitleText(rawTitle) ||
            inferThreadTaskTitle(undefined, messages(), t("task.fromAttachment"));
      const persistTitle =
        localizedFailureCopy(rawTitle, undefined, locale(), viewerIsAdmin()) !== null
          ? ""
          : inferred;
      const groupBots = assignableBots(props.group, view.team.bots() ?? []);
      const soleAssignee = groupBots.length === 1 ? (groupBots[0]?.id ?? null) : null;
      await view.workspace.commands.command("task_promote", {
        message: props.thread,
        state: "in_progress",
        ...(persistTitle !== "" ? { title: persistTitle } : {}),
        assignee: soleAssignee,
        tags: [],
        needs: [],
      });
      if (!disposed && currentVisit === visitGeneration) props.onTaskChanged();
    } catch (reason) {
      if (!disposed && currentVisit === visitGeneration) setTaskActionError(messageFor(reason));
    } finally {
      if (!disposed && currentVisit === visitGeneration) setTaskBusy(false);
    }
  }

  async function startBoundTask() {
    const task = boundTask();
    const permissions = boundTaskPermissions();
    if (
      !task ||
      !permissions?.canSetState ||
      (task.state !== "draft" && task.state !== "paused") ||
      taskBusy()
    ) {
      return;
    }
    const plan = planPlainGroupReady(props.group, task, view.team.bots() ?? []);
    if (plan.kind === "no_assignee") {
      setTaskActionError(t("task.create.noAssignee"));
      return;
    }
    if (plan.kind === "pick_assignee") {
      setTaskActionError(null);
      props.onEditTask(task, { thenSetReady: true });
      return;
    }
    const currentVisit = visitGeneration;
    let updatedAssignee = false;
    setTaskBusy(true);
    setTaskActionError(null);
    try {
      if (plan.kind === "assign_sole") {
        await view.workspace.commands.command("task_update", {
          task: task.task,
          assignee: plan.botId,
        });
        updatedAssignee = true;
      }
      // Re-check identity and permission before the state write; a Task that
      // changed while assigning still refreshes the partial success.
      const latest = boundTask();
      const latestPermissions = boundTaskPermissions();
      if (
        latest?.task !== task.task ||
        !latestPermissions?.canSetState ||
        (latest.state !== "draft" && latest.state !== "paused")
      ) {
        if (updatedAssignee && !disposed && currentVisit === visitGeneration) {
          props.onTaskChanged();
        }
        return;
      }
      await view.workspace.commands.command("task_set_state", {
        task: task.task,
        state: "ready",
      });
      if (!disposed && currentVisit === visitGeneration) props.onTaskChanged();
    } catch (reason) {
      if (!disposed && currentVisit === visitGeneration) {
        if (updatedAssignee) props.onTaskChanged();
        setTaskActionError(messageFor(reason));
      }
    } finally {
      if (!disposed && currentVisit === visitGeneration) setTaskBusy(false);
    }
  }

  async function retryBoundTask() {
    const task = boundTask();
    const permissions = boundTaskPermissions();
    if (!task || !permissions?.canReopen || task.state !== "failed" || taskBusy()) return;
    const currentVisit = visitGeneration;
    setTaskBusy(true);
    setTaskActionError(null);
    try {
      await view.workspace.commands.command("task_reopen", { task: task.task });
      if (!disposed && currentVisit === visitGeneration) props.onTaskChanged();
    } catch (reason) {
      if (!disposed && currentVisit === visitGeneration) setTaskActionError(messageFor(reason));
    } finally {
      if (!disposed && currentVisit === visitGeneration) setTaskBusy(false);
    }
  }

  function continueBoundTask() {
    const task = boundTask();
    if (task === null || taskBusy()) return;
    const botId = taskExecutor(task);
    if (botId === null || !canPostGroup(props.group, view.workspace.account())) return;
    const bot = identity.botOf(botId);
    if (bot === null) return;
    void send(`@${bot.name} ${t("chat.activity.continuePrompt")}`, [], {
      mentions: [botId],
      thread: props.thread,
    });
  }

  async function loadTaskHistory(task: TaskView, force = false) {
    const key = `${task.task}\0${task.changed_seq}`;
    if (!force && key === historyKey) return;
    historyKey = key;
    const current = ++historyGeneration;
    const currentVisit = visitGeneration;
    setTaskHistoryLoading(true);
    setTaskHistoryError(null);
    try {
      const answer = await view.workspace.commands.command("task_show", { task: task.task });
      if (disposed || current !== historyGeneration || currentVisit !== visitGeneration) return;
      setTaskHistory(answer.state_history ?? []);
    } catch (reason) {
      if (disposed || current !== historyGeneration || currentVisit !== visitGeneration) return;
      setTaskHistoryError(messageFor(reason));
    } finally {
      if (!disposed && current === historyGeneration && currentVisit === visitGeneration) {
        setTaskHistoryLoading(false);
      }
    }
  }

  function retryTaskHistory() {
    const task = boundTask();
    if (task !== null) void loadTaskHistory(task, true);
  }

  const stripLeadingMentions = (raw: string): string =>
    raw
      .replace(/^(?:\s*@[^\s@]+)+\s*/g, "")
      .replace(/\s+/g, " ")
      .trim();

  const explicitTaskTitle = () => boundTask()?.title?.trim() || null;

  const title = () => {
    const explicit = explicitTaskTitle();
    if (explicit) return explicit;
    const preview = summary()?.thread.preview?.trim();
    if (preview) {
      const cleaned = stripLeadingMentions(localizedPreview(preview));
      if (cleaned !== "") return cleaned;
    }
    const root = messages().find((message) => message.id === props.thread);
    const localizedRoot = root ? { ...root, text: localizedPreview(root.text) } : undefined;
    const inferred = inferThreadTaskTitle(localizedRoot, messages());
    if (inferred !== "") return localizedPreview(inferred);
    const rawRootLine = root ? (root.text.split("\n")[0]?.trim() ?? "") : "";
    const rootLine = root ? localizedPreview(rawRootLine) || cardSummary(root.card) : "";
    const cleanedRoot = stripLeadingMentions(rootLine);
    return cleanedRoot || rootLine || t("group.threads.label");
  };
  async function load(
    thread: string,
    conversation = props.group.id,
    commands = view.workspace.commands,
    options: { hot?: boolean } = {},
  ) {
    const current = ++generation;
    const hot = options.hot === true;
    const cache = untrack(() => props.threadCache);
    const token = cache?.beginThreadFetch(conversation, thread, "group");
    loadingInFlight = true;
    if (!hot) setLoading(true);
    setError(null);
    try {
      const answer = await commands.command("conversation_read", {
        conversation,
        thread,
        limit: 50,
      });
      if (current !== generation) return;
      const page = unpackMessagePage(answer);
      const next = mergeRefreshedMessages(untrack(messages), page.messages, page.has_more);
      view.session.onNoteThreads()?.(next);
      setMessages(next);
      let nextHasEarlier = untrack(hasEarlier);
      let nextOlderCursor = untrack(olderCursor);
      if (next.length === page.messages.length) {
        nextHasEarlier = page.has_more;
        nextOlderCursor = page.older_cursor ?? null;
        setHasEarlier(nextHasEarlier);
        setOlderCursor(nextOlderCursor);
      }
      setLoaded(true);
      if (cache && token) {
        cache.commitThread(conversation, thread, token, {
          kind: "group",
          messages: next,
          hasEarlierMessages: nextHasEarlier,
          olderCursor: nextOlderCursor,
        });
      }
      settleLoad();
    } catch (reason) {
      if (isAccessLost(reason)) {
        cache?.evictThread(conversation, thread);
        if (current !== generation) return;
        reloadPending = false;
        setMessages([]);
        setHasEarlier(false);
        setOlderCursor(null);
        setLoaded(false);
        setError(messageFor(reason));
        settleLoad();
        return;
      }
      if (current !== generation) return;
      if (hot) cache?.markThreadDirty(conversation, thread);
      setError(messageFor(reason));
      settleLoad();
    }
  }

  async function loadEarlier(): Promise<boolean> {
    const cursor = olderCursor();
    if (!cursor || !hasEarlier() || loadingEarlier()) return false;
    const currentVisit = visitGeneration;
    setLoadingEarlier(true);
    try {
      const answer = await view.workspace.commands.command("conversation_read", {
        conversation: props.group.id,
        thread: props.thread,
        before_seq: cursor,
        limit: 50,
      });
      if (currentVisit !== visitGeneration) return false;
      const page = unpackMessagePage(answer);
      view.session.onNoteThreads()?.(page.messages);
      setMessages((previous) => prependEarlierMessages(previous, page.messages));
      setHasEarlier(page.has_more);
      setOlderCursor(page.older_cursor ?? null);
      return page.messages.length > 0;
    } catch (reason) {
      if (currentVisit === visitGeneration) setError(messageFor(reason));
      return false;
    } finally {
      if (currentVisit === visitGeneration) setLoadingEarlier(false);
    }
  }

  function settleLoad() {
    loadingInFlight = false;
    setLoading(false);
    if (!reloadPending) return;
    reloadPending = false;
    // The read answered with the snapshot it took before the live reply. Read
    // once more so the open Thread lands the Message that arrived in flight.
    queueMicrotask(() => void load(props.thread));
  }

  createEffect(
    () => `${props.group.id}\0${props.thread}`,
    (key) => {
      const split = key.indexOf("\0");
      const group = key.slice(0, split);
      const thread = key.slice(split + 1);
      visitGeneration += 1;
      threadTaskStatusGeneration += 1;
      if (threadTaskStatusTimer !== null) {
        clearTimeout(threadTaskStatusTimer);
        threadTaskStatusTimer = null;
      }
      setThreadTaskStatus({});
      setThreadTaskStatusCovered(new Set<string>());
      lastMarkedKey = "";
      setInitialReadSeq(
        untrack(() => {
          const threadKey = `${group}/${thread}`;
          const wasUnread = Boolean(view.session.unreadThreads()?.[thread]);
          if (!wasUnread) return null;
          const seq = maxSeq(
            view.session.readSeqs()?.[threadKey],
            view.session.readBaselineSeq() ?? undefined,
          );
          return seq !== "0" ? seq : null;
        }),
      );
      const cached = untrack(() => props.threadCache?.getThread(group, thread));
      if (cached) {
        setMessages(cached.messages);
        setHasEarlier(cached.hasEarlierMessages);
        setOlderCursor(cached.olderCursor);
        setLoaded(true);
        setLoading(false);
        untrack(() => view.session.onNoteThreads()?.(cached.messages));
      } else {
        setMessages([]);
        setHasEarlier(false);
        setOlderCursor(null);
        setLoaded(false);
        setLoading(true);
      }
      setLoadingEarlier(false);
      setTaskBusy(false);
      setTaskActionError(null);
      setThreadMenuOpen(false);
      setHistoryOpen(false);
      setTaskHistory(null);
      setTaskHistoryLoading(false);
      setTaskHistoryError(null);
      historyKey = "";
      historyGeneration += 1;
      void load(
        thread,
        group,
        untrack(() => view.workspace.commands),
        { hot: cached !== undefined },
      );
    },
  );
  // The state timeline is fetched only while the reader has its fold open and
  // refreshes only when the Task's changed_seq moves; a collapsed panel makes
  // zero task_show calls.
  createEffect(
    () => {
      const task = boundTask();
      if (!historyOpen() || task === null) return null;
      return { key: `${task.task}\0${task.changed_seq}`, task };
    },
    (current) => {
      if (current === null || current.key === historyKey) return;
      void loadTaskHistory(current.task);
    },
  );
  // Once the Thread's messages have landed (and as live messages arrive while
  // visible), advance this Thread's persisted read watermark.
  function markCurrentThreadRead(groupId: string, threadId: string, list: readonly Message[]) {
    if (typeof document !== "undefined" && document.visibilityState === "hidden") return;
    let newestSeq: string | null = null;
    for (const message of list) {
      if (message.seq === "optimistic") continue;
      if (newestSeq === null || compareSeq(message.seq, newestSeq) > 0) {
        newestSeq = message.seq;
      }
    }
    const key = `${groupId}\0${threadId}\0${newestSeq ?? ""}`;
    if (key === lastMarkedKey) return;
    lastMarkedKey = key;
    view.session.onMarkThreadRead()?.(groupId, threadId, newestSeq);
  }
  createEffect(
    () => ({
      group: props.group.id,
      thread: props.thread,
      ready: loaded() && error() === null && view.chrome.retiring() !== true,
      list: messages(),
    }),
    ({ group, thread, ready, list }) => {
      if (!ready) return;
      untrack(() => markCurrentThreadRead(group, thread, list));
    },
  );
  if (typeof document !== "undefined") {
    const onVisible = () => {
      if (document.visibilityState !== "visible") return;
      if (!untrack(loaded) || untrack(error) !== null || view.chrome.retiring() === true) return;
      markCurrentThreadRead(props.group.id, props.thread, untrack(messages));
    };
    document.addEventListener("visibilitychange", onVisible);
    onCleanup(() => document.removeEventListener("visibilitychange", onVisible));
  }
  // The Group record remains authoritative while this Thread is open. A new
  // Message anywhere in the Group is a cheap cue to read this Thread again.
  createEffect(
    () => `${view.session.messages().at(-1)?.id ?? ""}\0${view.session.groupMessageVersion() ?? 0}`,
    (signal, previous) => {
      if (previous === undefined || signal === previous) return;
      if (untrack(loading) || loadingInFlight) {
        reloadPending = true;
        return;
      }
      reloadPending = false;
      void untrack(() => load(props.thread, props.group.id, view.workspace.commands));
    },
  );
  onCleanup(() => {
    generation += 1;
    visitGeneration += 1;
    threadTaskStatusGeneration += 1;
    if (threadTaskStatusTimer !== null) {
      clearTimeout(threadTaskStatusTimer);
      threadTaskStatusTimer = null;
    }
    loadingInFlight = false;
    disposed = true;
  });
  const TASK_STATUS_REFRESH_BATCH = 40;
  const chunked = <T,>(items: readonly T[], size: number): T[][] => {
    const chunks: T[][] = [];
    for (let index = 0; index < items.length; index += size) {
      chunks.push(items.slice(index, index + size));
    }
    return chunks;
  };
  const threadTaskTargets = createMemo(() => {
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
    for (const message of messages()) {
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
      }
    }
    return { tasks, threads };
  });
  const threadUnhydratedTargets = createMemo(() => {
    const covered = threadTaskStatusCovered();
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
    for (const message of messages()) {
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
      }
    }
    return { tasks, threads };
  });
  createEffect(
    () => {
      if (!loaded()) return null;
      const targets = threadTaskTargets();
      const unhydrated = threadUnhydratedTargets();
      return {
        group: props.group.id,
        thread: props.thread,
        targets,
        unhydrated,
        events: view.workspace.taskEvents() ?? 0,
        key: `${JSON.stringify(targets)}\0${JSON.stringify(unhydrated)}`,
      };
    },
    (state, previous) => {
      if (state === null) return;
      const hasTargets = state.targets.tasks.length > 0 || state.targets.threads.length > 0;
      if (!hasTargets) {
        threadTaskStatusGeneration += 1;
        if (threadTaskStatusTimer !== null) {
          clearTimeout(threadTaskStatusTimer);
          threadTaskStatusTimer = null;
        }
        return;
      }
      const hasUnhydrated =
        state.unhydrated.tasks.length > 0 || state.unhydrated.threads.length > 0;
      const switched =
        previous == null || previous.group !== state.group || previous.thread !== state.thread;
      const eventsAdvanced =
        previous != null && state.events > 0 && state.events !== previous.events;
      const changed = switched || previous?.key !== state.key;
      if (switched && !hasUnhydrated) return;
      if (!eventsAdvanced && !(hasUnhydrated && changed)) return;
      const current = ++threadTaskStatusGeneration;
      if (threadTaskStatusTimer !== null) clearTimeout(threadTaskStatusTimer);
      threadTaskStatusTimer = setTimeout(() => {
        threadTaskStatusTimer = null;
        if (current !== threadTaskStatusGeneration) return;
        const payloads: Array<{
          tasks?: string[];
          threads?: Array<{ group: string; thread: string }>;
        }> = [];
        for (const tasks of chunked(state.targets.tasks, TASK_STATUS_REFRESH_BATCH)) {
          payloads.push({ tasks });
        }
        for (const threads of chunked(state.targets.threads, TASK_STATUS_REFRESH_BATCH)) {
          payloads.push({ threads });
        }
        const requested = new Set<string>();
        for (const task of state.targets.tasks) requested.add(`task:${task}`);
        for (const thread of state.targets.threads) {
          requested.add(`thread:${thread.group}:${thread.thread}`);
        }
        void Promise.all(
          payloads.map((payload) =>
            view.workspace.commands.command("task_status_refresh", payload),
          ),
        )
          .then((results) => {
            if (current !== threadTaskStatusGeneration) return;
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
            setThreadTaskStatus(next);
            setThreadTaskStatusCovered(requested);
          })
          .catch(() => {});
      }, 80);
    },
  );

  const messageIds = createMemo(() => new Set(messages().map((message) => message.id)));
  const runIds = createMemo(
    () =>
      new Set(
        messages().flatMap((message) => [
          ...(message.run ? [message.run] : []),
          ...(message.runs ?? []),
        ]),
      ),
  );
  // Runs anchored directly to this Thread's Messages plus active Group Runs
  // attributed to this Thread via `GroupRunSummary.thread_id` or the live Run
  // registry (covering ProcessEvent and SubagentDelivery Runs whose anchor
  // Message belongs to this Thread without listing their Run ID).
  const threadRunIds = createMemo(() => {
    const ids = new Set(runIds());
    for (const summary of props.group.active_runs ?? []) {
      if (summary.thread_id === props.thread) {
        ids.add(summary.run);
      }
    }
    if (view.session.runThreadOf) {
      for (const activity of view.session.activities() ?? []) {
        if (view.session.runThreadOf(activity.run) === props.thread) ids.add(activity.run);
      }
      for (const request of view.session.credentials() ?? []) {
        if (view.session.runThreadOf(request.run) === props.thread) ids.add(request.run);
      }
      for (const approval of view.session.groupApprovals() ?? []) {
        if ("run" in approval && view.session.runThreadOf(approval.run) === props.thread) {
          ids.add(approval.run);
        }
      }
    }
    return ids;
  });
  // The Runs of the Subagents working in this Thread. A Subagent's Run is no
  // Message's Run, so the Thread's own background read is what places its
  // Approval card here. Remember seen Runs per Thread so a live Approval
  // answered before the Space's approval read returns stays anchored after the
  // Subagent finishes and leaves `background()`.
  const seenThreadSubagentRuns = new Map<string, Set<string>>();
  const threadSubagentRuns = createMemo(() => {
    const thread = props.thread;
    let known = seenThreadSubagentRuns.get(thread);
    if (!known) {
      known = new Set<string>();
      seenThreadSubagentRuns.set(thread, known);
    }
    for (const item of background()) known.add(item.run);
    return new Set(known);
  });
  const threadApprovals = (): GroupApproval[] =>
    (view.session.groupApprovals() ?? []).filter((approval) => {
      if ("run" in approval) {
        if (approval.thread) return approval.thread === props.thread;
        // The Acting User's complete Card belongs to the Thread its Run works
        // in, whether that Run is the parent's own or a Subagent of it.
        return threadRunIds().has(approval.run) || threadSubagentRuns().has(approval.run);
      }
      const context = approval as unknown as {
        thread?: unknown;
        thread_id?: unknown;
        root?: unknown;
      };
      const named = [context.thread, context.thread_id, context.root].find(
        (value): value is string => typeof value === "string" && value !== "",
      );
      if (named) return named === props.thread;
      const actions = new Set(
        threadActivities().flatMap((activity) => activity.actions.map((action) => action.action)),
      );
      if (approval.action && actions.has(approval.action)) return true;
      // With one Thread in the Group, an audience projection that carries no
      // identifier still has only one possible root.
      return props.summaries.length === 1;
    });
  const threadQuestions = (): Record<string, QuestionView> => {
    const known: Record<string, QuestionView> = {};
    for (const question of Object.values(view.session.questions())) {
      if (messageIds().has(question.message)) {
        known[question.question] = question;
        continue;
      }
      // The Group record may know the carrying Message before this Thread's
      // read answers, or after that read fails. Keep the Question addressable
      // so an ordinary reply can never slip past as its answer.
      const message = view.session
        .messages()
        .find((candidate) => candidate.id === question.message);
      if (message && (message.id === props.thread || message.thread_id === props.thread)) {
        known[question.question] = question;
      }
    }
    return known;
  };
  const pendingQuestionList = createMemo(() =>
    Object.values(threadQuestions())
      .filter((question) => question.decision == null && !question.expired && !question.closed)
      .sort((left, right) => compareSeq(left.seq, right.seq)),
  );
  const waitingQuestion = () => pendingQuestionList()[0] ?? null;
  // A Question Card whose authoritative Question has not arrived (for example
  // after a failed Question read) is unknown, not absent. Keep ordinary
  // replies blocked until the Space answers or the reader retries.
  const unknownQuestion = () => {
    const seen = new Set<string>();
    for (const message of [...view.session.messages(), ...messages()]) {
      if (message.card?.kind !== "question" || !message.card.question) continue;
      if (message.id !== props.thread && message.thread_id !== props.thread) continue;
      if (seen.has(message.card.question)) continue;
      seen.add(message.card.question);
      if (view.session.questions()[message.card.question] === undefined) return true;
    }
    return false;
  };
  // Questions this reader may settle are shown one at a time at the foot of
  // the Thread. Their Message stays in the history as a row, but its inline
  // Card is withheld while the dock owns the answer controls.
  const pendingQuestions = createMemo(() => {
    const answerable = view.session.answerableQuestions();
    const canPost = canPostGroup(props.group, view.workspace.account());
    return pendingQuestionList().filter(
      (question) =>
        question.can_answer ??
        (canPost && (answerable === undefined || answerable[question.question] !== undefined)),
    );
  });
  const dockQuestion = () => pendingQuestions()[0] ?? null;
  const blockedQuestion = createMemo(() => {
    const waiting = waitingQuestion();
    return waiting && dockQuestion() === null ? waiting : null;
  });
  const compact = () => props.compact === true || view.chrome.mobile() === true;
  const mobile = () => view.chrome.mobile() === true;
  const phoneLayout = createMediaQuery("(max-width: 560px)");
  // The origin recorded on the current history step drives the Thread's Back
  // label, the desktop return control, and the phone Group link.
  const navOrigin = (): HistoryNavOrigin | null =>
    readHistoryNavOrigin(
      (history.state as { nehaNavOrigin?: unknown } | null | undefined)?.nehaNavOrigin,
    );
  const isExternalOrigin = () => {
    const kind = navOrigin()?.kind;
    return (
      kind === "chat" ||
      kind === "thread" ||
      kind === "board" ||
      kind === "all-tasks" ||
      kind === "page"
    );
  };
  const originLabel = () => navOrigin()?.label ?? null;
  const backLabel = () => {
    const origin = navOrigin();
    if (props.openedFromBoard || origin?.kind === "group-board") {
      return t("group.thread.backToBoard");
    }
    if (origin === null) return t("group.thread.backToGroup");
    switch (origin.kind) {
      case "group":
        return t("group.thread.backToGroup");
      case "chat":
        return origin.label
          ? t("group.thread.backToOrigin", { name: origin.label })
          : t("group.thread.back");
      case "thread":
        return t("group.thread.backToThread");
      case "board":
        return origin.label
          ? t("group.thread.backToOrigin", { name: origin.label })
          : t("group.thread.backToBoard");
      case "all-tasks":
        return t("group.thread.backToAllTasks");
      case "page":
        return t("group.thread.backToPage");
      case "roster":
        return t("group.thread.backToRoster");
      default:
        return t("group.thread.back");
    }
  };
  const groupPhone = createMediaQuery("(max-width: 900px)");
  // A foreground Question is one the Space would record as the answer to the
  // next ordinary Message: a User Run, or a BoardTask Run in this threaded
  // container, never a Subagent. A background Run's Question keeps its dock
  // without locking the ordinary Thread reply; an origin not read yet stays
  // blocking, like an unknown Question Card.
  const foregroundQuestion = (question: QuestionView) => {
    if (view.session.isSubagentRun?.(question.run) === true) return false;
    const origin = view.session.runOriginOf?.(question.run);
    return origin === undefined || origin === "user" || origin === "board_task";
  };
  // An unknown Question Card has no authoritative origin yet; keep ordinary
  // replies blocked until the Space answers or the reader retries.
  const foregroundQuestionWait = () =>
    pendingQuestionList().some(foregroundQuestion) || unknownQuestion();
  const threadReady = () => loaded() && error() === null;
  const threadRootMessage = createMemo(
    () =>
      messages().find((message) => message.id === props.thread) ??
      view.session.messages().find((message) => message.id === props.thread) ??
      null,
  );
  // A root that carries a Card (Page, App, Task, Question, ...) or any
  // non-image/unloaded attachment stays in the reply stream so its interactive
  // Card and downloadable files remain reachable; the compact origin bar
  // belongs to plain text and raster-image starters.
  const rootHasActiveSummon = () => {
    const root = threadRootMessage();
    if (root === null || connectionUncertain()) return false;
    const handled = view.workspace.handledSummons?.() ?? {};
    return (view.workspace.attentionSummons?.() ?? []).some(
      (item) =>
        item.conversation === props.group.id &&
        item.message === root.id &&
        handled[item.message] !== true,
    );
  };
  const rootCollapsible = () => {
    const root = threadRootMessage();
    if (root === null || root.card || rootHasActiveSummon()) return false;
    return messageFiles(root).every((id) => {
      const file = view.session.files()[id];
      return file !== undefined && isSafeRasterImage(file.media_type);
    });
  };
  const rootPreview = () => {
    const raw = threadRootMessage()?.text ?? "";
    return plainPreview(localizedPreview(raw));
  };
  const rootMentionBots = (root: Message) =>
    (root.mentions ?? []).flatMap((id) => {
      const bot = identity.botOf(id);
      return bot ? [{ name: bot.name, picture: bot.picture }] : [];
    });
  const rootMentionUsers = (root: Message) =>
    (root.mentions ?? []).flatMap((id) => {
      if (id === view.workspace.account().id) {
        return [{ name: view.workspace.account().display_name }];
      }
      const user = view.workspace.users().find((known) => known.id === id);
      return user ? [{ name: user.display_name }] : [];
    });
  const [rootExpanded, setRootExpanded] = createSignal(false);
  const [rootLightbox, setRootLightbox] = createSignal<{
    index: number;
    trigger: HTMLElement;
  } | null>(null);
  const rootImageFiles = createMemo(() => {
    const root = threadRootMessage();
    if (!root) return [];
    return messageFiles(root)
      .map((id) => view.session.files()[id])
      .filter((file): file is NonNullable<typeof file> => Boolean(file))
      .filter((file) => isSafeRasterImage(file.media_type));
  });
  createEffect(
    () => `${props.group.id}:${props.thread}`,
    () => {
      setRootExpanded(false);
      setRootLightbox(null);
    },
  );
  const dockMessageIds = createMemo(() => new Set(pendingQuestions().map((q) => q.message)));
  const visibleMessages = () =>
    messages().filter(
      (message) =>
        !(message.card?.kind === "question" && dockMessageIds().has(message.id)) &&
        // A phone shows a plain text/image root in its compact origin bar
        // instead of repeating it as the first bubble of the reply stream.
        !(view.chrome.mobile() === true && rootCollapsible() && message.id === props.thread),
    );
  // The credential request Cards of this Thread. Prefer the Space's
  // authoritative `thread` when present, falling back to Run/Subagent matching
  // for older Spaces or unattributed live events.
  const threadCredentials = (): VaultRequest[] =>
    (view.session.credentials() ?? []).filter((request) =>
      request.thread != null
        ? request.thread === props.thread
        : threadRunIds().has(request.run) || threadSubagentRuns().has(request.run),
    );
  const threadActivities = (): RunActivity[] =>
    (view.session.activities() ?? []).filter(
      (activity) => threadRunIds().has(activity.run) || activity.threadId === props.thread,
    );

  // This Thread's queued main Run, if any. The Group projection names it;
  // run_show gives its place, whether the Bot is busy in other Conversations,
  // and whether this reader is the Run's actor (the authority to cancel it).
  // Prefer the viewer's own queued Run (run_show only reads the actor's Runs),
  // then one the projection marks stoppable, then the first match.
  const [threadQueueInfo, setThreadQueueInfo] = createSignal<{
    run: string;
    progress: RunProgress;
    bot: string | null;
  } | null>(null);
  let threadQueueGeneration = 0;
  const threadQueuedSummary = createMemo(() => {
    const queued = (props.group.active_runs ?? []).filter(
      (summary) => summary.thread_id === props.thread && summary.status === "queued",
    );
    const owned = ownedThreadRuns();
    return (
      queued.find((summary) => owned.has(summary.run)) ??
      queued.find((summary) => summary.can_stop === true) ??
      queued[0] ??
      null
    );
  });
  let queueThreadKey: string | null = null;
  createEffect(
    () => `${props.group.id}:${props.thread}`,
    (key) => {
      if (queueThreadKey === null) {
        queueThreadKey = key;
        return;
      }
      if (key === queueThreadKey) return;
      queueThreadKey = key;
      threadQueueGeneration += 1;
      setThreadQueueInfo(null);
    },
  );
  createEffect(
    () => threadQueuedSummary()?.run ?? null,
    (run) => {
      const generation = ++threadQueueGeneration;
      if (run === null) {
        setThreadQueueInfo(null);
        return;
      }
      void view.workspace.commands
        .command("run_show", { run })
        .then((shown) => {
          if (generation !== threadQueueGeneration) return;
          if (shown.status !== "queued") {
            setThreadQueueInfo(null);
            return;
          }
          setThreadQueueInfo({
            run,
            progress: {
              status: "queued",
              ...(shown.position !== undefined ? { position: shown.position } : {}),
              ...(shown.busy_elsewhere === true ? { busyElsewhere: true } : {}),
            },
            bot: shown.bot,
          });
        })
        .catch(() => {
          if (generation === threadQueueGeneration) {
            setThreadQueueInfo({
              run,
              progress: { status: "queued" },
              bot: null,
            });
          }
        });
    },
  );
  onCleanup(() => {
    threadQueueGeneration += 1;
  });
  const threadQueue = (): RunProgress | null => {
    const summary = threadQueuedSummary();
    const info = threadQueueInfo();
    if (summary === null) return null;
    return info !== null && info.run === summary.run ? info.progress : null;
  };
  const queueBot = () => {
    const summary = threadQueuedSummary();
    const info = threadQueueInfo();
    if (summary === null || info === null || info.run !== summary.run) return null;
    const bot = view.team.bots()?.find((candidate) => candidate.id === (info.bot ?? summary.bot));
    return bot ? { id: bot.id, name: bot.name } : null;
  };
  const queueActiveWork = createActiveWorkController({
    commands: view.workspace.commands,
    botId: () => queueBot()?.id ?? null,
    tick: () => view.session.runEvents?.() ?? 0,
    uncertain: () => connectionUncertain(),
  });

  const status = createChatStatus(
    {
      get account() {
        return view.workspace.account();
      },
      get group() {
        return props.group;
      },
      threaded: true,
      get bot() {
        return null;
      },
      get groupApprovals() {
        return threadApprovals();
      },
      get approvals() {
        return [];
      },
      get credentials() {
        return threadCredentials();
      },
      get questions() {
        return threadQuestions();
      },
      get runOriginOf() {
        return view.session.runOriginOf;
      },
      get isSubagentRun() {
        return view.session.isSubagentRun;
      },
      get status() {
        return threadStatus();
      },
      get queue() {
        return threadQueue();
      },
      get waiting() {
        return null;
      },
      get waitingRun() {
        return null;
      },
    },
    identity,
  );

  // L1 waits that belong to this Thread. The Thread head names them only when
  // their Card is off-screen; the Group header counts the whole Group.
  const threadWaitingEntries = createMemo(() => {
    const group = props.group;
    const waiting = groupWaitingForMe(group.id, view.workspace.attentionEntries() ?? []);
    if (!waiting) return [];
    const all = [...view.session.messages(), ...messages()];
    const questions = threadQuestions();
    const approvals = threadApprovals();
    const credentials = threadCredentials();
    return waiting.entries
      .filter((entry) => {
        switch (entry.kind) {
          case "question":
            return (
              questions[entry.question.question] !== undefined ||
              threadForEntry(entry, group, all, props.summaries) === props.thread
            );
          case "approval":
            return approvals.some((card) => card.approval === entry.approval.approval);
          case "credential":
            return credentials.some((request) => request.request === entry.request.request);
          case "control_request":
            return threadForEntry(entry, group, all, props.summaries) === props.thread;
          default:
            return false;
        }
      })
      .sort(compareWaitingEntries);
  });
  const threadSummons = createMemo(() => {
    if (connectionUncertain()) return [];
    const handled = view.workspace.handledSummons?.() ?? {};
    return (view.workspace.attentionSummons?.() ?? []).filter(
      (item) =>
        item.conversation === props.group.id &&
        (item.thread === props.thread || item.message === props.thread) &&
        handled[item.message] !== true,
    );
  });
  const threadWaitIds = createMemo(() => [
    ...threadWaitingEntries().map((entry) => attentionId(entry)),
    ...threadSummons().map((item) => `summon:${item.summon}`),
  ]);
  // Keep the local live projection aligned with the server hydrator: strip
  // control/bidi characters, bound lengths, and pick the same wait priority
  // (Approval > Credential > Question > Control).
  function sanitizeLiveCardText(raw: string, maxChars = 80): string {
    return sanitizeTaskStatusText(raw, maxChars);
  }
  function serverWaitPriority(kind: AttentionEntry["kind"]): number {
    switch (kind) {
      case "approval":
        return 0;
      case "credential":
        return 1;
      case "question":
        return 2;
      case "control_request":
        return 3;
      default:
        return 4;
    }
  }
  const threadVisibleWaits = createWaitCardVisibility({
    // The Question dock sits beside the Thread's scroll container, so the
    // whole Thread is the visibility surface; clipping ancestors still bound
    // a scrolled-out card.
    container: () => threadRoot,
    ids: threadWaitIds,
    active: () => view.chrome.retiring() !== true && !loading(),
    revision: () =>
      `${visibleMessages().length}|${messages().length}|${threadApprovals().length}|${pendingQuestionList().length}|${threadCredentials().length}|${threadSummons().length}|${loading() ? 1 : 0}|${summary()?.status ?? ""}`,
  });
  const threadOffscreenHard = createMemo(() => {
    const visible = threadVisibleWaits();
    return threadWaitingEntries().filter((entry) => !visible.has(attentionId(entry)));
  });
  const threadOffscreenSummons = createMemo(() => {
    const visible = threadVisibleWaits();
    return threadSummons().filter((item) => !visible.has(`summon:${item.summon}`));
  });
  const threadWaitJump = createMemo<WaitJumpSummary | null>(() => {
    const entries = threadWaitingEntries();
    const summons = threadSummons();
    const offscreenHard = threadOffscreenHard();
    const offscreenSummons = threadOffscreenSummons();
    const total = entries.length + summons.length;
    const offscreen = offscreenHard.length + offscreenSummons.length;
    if (total === 0 || offscreen === 0) return null;
    return {
      total,
      offscreen,
      kind: offscreenHard[0]?.kind ?? entries[0]?.kind ?? "question",
    };
  });
  function jumpThreadWait() {
    const hard = threadOffscreenHard()[0] ?? threadWaitingEntries()[0] ?? null;
    const summon = threadOffscreenSummons()[0] ?? threadSummons()[0] ?? null;
    const offscreenHard = threadOffscreenHard()[0] ?? null;
    const offscreenSummon = threadOffscreenSummons()[0] ?? null;
    const targetEntry = offscreenHard ?? (offscreenSummon === null ? hard : null);
    const targetSummon =
      offscreenSummon ?? (offscreenHard === null && targetEntry === null ? summon : null);
    const id =
      targetEntry !== null
        ? attentionId(targetEntry)
        : targetSummon !== null
          ? `summon:${targetSummon.summon}`
          : null;
    if (id === null) return;
    if (targetEntry?.kind === "approval") {
      const index = status
        .waiting()
        .findIndex((card) => card.approval === targetEntry.approval.approval);
      if (index !== -1) timeline.show(index);
    }
    const find = () => {
      for (const element of threadRoot?.querySelectorAll<HTMLElement>("[data-wait-card]") ?? []) {
        if (element.dataset.waitCard === id && element.isConnected) return element;
      }
      return null;
    };
    const focus = (remaining: number) => {
      if (disposed || view.chrome.retiring() === true) return;
      const card = find();
      if (card) {
        const reduce =
          typeof window.matchMedia === "function" &&
          window.matchMedia("(prefers-reduced-motion: reduce)").matches;
        card.scrollIntoView?.({
          block: "center",
          inline: "nearest",
          behavior: reduce ? "auto" : "smooth",
        });
        card.focus({ preventScroll: true });
        return;
      }
      if (remaining > 0) window.setTimeout(() => focus(remaining - 1), 25);
    };
    focus(80);
  }

  let handledWaitFocusSeq = 0;
  createEffect(
    () => {
      const request = props.focusWait;
      if (!request || request.thread !== props.thread || !loaded()) return null;
      return request;
    },
    (request) => {
      if (!request || request.seq === handledWaitFocusSeq) return;
      handledWaitFocusSeq = request.seq;
      untrack(() => {
        if (request.kind === "approval") {
          const index = status.waiting().findIndex((card) => card.approval === request.id);
          if (index !== -1) timeline.show(index);
        }
        const find = () => {
          for (const element of threadRoot?.querySelectorAll<HTMLElement>("[data-wait-card]") ??
            []) {
            if (element.dataset.waitCard === request.id && element.isConnected) return element;
          }
          return null;
        };
        const focus = (remaining: number) => {
          if (disposed || view.chrome.retiring() === true) return;
          const card = find();
          if (card) {
            card.scrollIntoView?.({ block: "center", inline: "nearest" });
            card.focus({ preventScroll: true });
            props.onFocusWaitHandled?.(request.seq);
            return;
          }
          if (remaining > 0) window.setTimeout(() => focus(remaining - 1), 25);
          else props.onFocusWaitHandled?.(request.seq);
        };
        focus(80);
      });
    },
  );

  const timeline = createMessageTimeline(
    {
      get account() {
        return view.workspace.account();
      },
      get activity() {
        return null;
      },
      get activities() {
        return threadActivities();
      },
      get conversationId() {
        return `${props.group.id}:${props.thread}`;
      },
      get conversationLoaded() {
        return !loading() && error() === null;
      },
      get group() {
        return props.group;
      },
      get messages() {
        return visibleMessages();
      },
      get status() {
        return threadStatus();
      },
      get focus() {
        return null;
      },
      get focusMessage() {
        return view.session.focusMessage();
      },
      get onFocused() {
        return view.session.onFocused;
      },
      get credentials() {
        return threadCredentials();
      },
      get questions() {
        return threadQuestions();
      },
      get retiring() {
        return view.chrome.retiring();
      },
      get onRetired() {
        return view.chrome.onRetired;
      },
      get stopped() {
        return view.session.threadStopped?.(props.group.id, props.thread) ?? null;
      },
      get thread() {
        return props.thread;
      },
      get readControls() {
        return mobile();
      },
    },
    status,
  );
  createChromeDepth({
    enabled: () => mobile(),
    root: () => conversationEl(),
    dock: () => dockEl(),
    stream: () => threadRoot?.querySelector<HTMLElement>(".chat__stream") ?? undefined,
    observeStream: false,
    onDepth: (top, dock) => timeline.setChromeDepth(top, dock),
  });

  const busySubmitting = () => sending() || view.session.submitting();

  async function send(
    text: string,
    files: File[],
    route?: MessageRoute,
    inFlightMode?: InFlightMode,
    onSent?: (message: string) => void,
    options?: SendOptions,
  ) {
    // A foreground Question owns the answer, and a Thread whose body has never
    // been read cannot promise that no Question is waiting. An App Card must
    // not post an ordinary reply the Space would record as an answer.
    if (busySubmitting() || !threadReady() || foregroundQuestionWait()) return "failed";
    const thread = props.thread;
    const wasArchived = isArchived();
    setSending(true);
    setSendError(null);
    try {
      const outcome = await view.session.onSend(
        text,
        files,
        { ...route, replyTo: route?.replyTo ?? thread, thread },
        inFlightMode,
        onSent,
        options,
      );
      if (
        outcome === "failed" &&
        !options?.signal?.aborted &&
        !(files.length > 0 && isAttachmentSizeError(view.workspace.error(), files))
      ) {
        setSendError(t("group.threads.sendFailed"));
      }
      if (outcome === "unknown") setSendError(t("group.threads.sendUnknown"));
      if (outcome !== "failed" && wasArchived) {
        setLocalArchived(false);
        props.onTaskChanged();
      }
      if (outcome !== "failed") {
        const targets = route?.allBots
          ? props.group.members.flatMap((member) =>
              member.member.kind === "bot" ? [member.member.id] : [],
            )
          : (route?.mentions ?? []);
        for (const bot of targets) {
          view.session.retireThreadStoppedForBot?.(props.group.id, thread, bot);
        }
      }
      if (outcome !== "failed" && !disposed) await load(thread);
      return outcome;
    } finally {
      setSending(false);
    }
  }

  const composer = createComposer(
    {
      get group() {
        return props.group;
      },
      get bot() {
        return null;
      },
      get localComputerId() {
        return view.session.localComputerId();
      },
      get submitting() {
        return busySubmitting();
      },
      get draft() {
        return draft();
      },
      get edits() {
        return edits();
      },
      get retiring() {
        return view.chrome.retiring();
      },
      get error() {
        return view.workspace.error();
      },
      onDraft: (text) => writeDraft(text),
      onEdit: (text) => {
        writeDraft(text, true);
      },
      onSend: send,
    },
    identity,
    () => undefined,
    send,
    () => !threadReady() || foregroundQuestionWait(),
    {
      current: props.threadComposerState,
      publish: props.onThreadComposerPublish,
      release: props.onThreadComposerRelease,
      signal: props.threadUploadSignal,
    },
    undefined,
    () => threadReady(),
  );

  const nextPrompt = createNextPromptController({
    commands: view.workspace.commands,
    accountId: () => view.workspace.account().id,
    chatId: () => props.group.id,
    thread: () => props.thread,
    messages: () => messages(),
    group: () => props.group,
    archived: () => props.group.archived === true || isArchived(),
    busy: () =>
      busySubmitting() ||
      threadStatus() === "working" ||
      threadStatus() === "waiting" ||
      threadQueue() !== null ||
      threadActiveMainRuns().length > 0,
    approvals: () => threadApprovals(),
    credentials: () => threadCredentials(),
    questions: () => threadQuestions(),
    controlPending: () => status.controlRequest() !== null,
    draft: () => draft(),
    attachmentsCount: () => composer.attachments().length,
    mentionOpen: () => composer.mentionOpen(),
  });

  createEffect(
    () =>
      composer.uploading() ||
      composer.sendFailure() === "file_too_large" ||
      (view.workspace.error() != null && composer.dismissedError() === view.workspace.error()),
    (owned) => {
      props.onComposerErrorOwned?.(owned);
    },
  );

  // The Thread's own process list and coding-conversation layers. A reader
  // opened here keeps the Thread scope for switching and returns to the
  // Thread's own messages without touching the Group stream behind it.
  const processList = createProcessList(view.workspace.commands, () => ({
    chat: props.group.id,
    thread: props.thread,
  }));
  const codingOptions = createMemo(() =>
    codingDirectoryOptions({
      chat: props.group.id,
      group: true,
      bot: null,
      bots: view.team.bots(),
      computers: view.session.computers(),
      messages: messages(),
      summaries: props.summaries,
      tasks: props.tasks,
    }),
  );
  function focusThreadControl(): HTMLElement | undefined {
    const root = threadRoot;
    if (!root) return undefined;
    return (
      root.querySelector<HTMLElement>(
        ".thread-view__back, .thread-view__close, .thread-view__layout, .thread-view__more",
      ) ?? undefined
    );
  }
  const [threadCodingNote, setThreadCodingNote] = createSignal<string | null>(null);
  let threadCodingNoteTimer: number | undefined;
  onCleanup(() => {
    if (threadCodingNoteTimer !== undefined) window.clearTimeout(threadCodingNoteTimer);
  });
  function showThreadCodingNote(text: string) {
    setThreadCodingNote(text);
    if (threadCodingNoteTimer !== undefined) window.clearTimeout(threadCodingNoteTimer);
    threadCodingNoteTimer = window.setTimeout(() => {
      threadCodingNoteTimer = undefined;
      setThreadCodingNote(null);
    }, 2_600);
  }
  function revealThreadMessage(messageId: string) {
    queueMicrotask(() => {
      const root = threadRoot;
      if (!root) return;
      let target: HTMLElement | null = null;
      for (const article of root.querySelectorAll<HTMLElement>("article[data-message]")) {
        if (article.dataset.message === messageId && article.isConnected) {
          target = article;
          break;
        }
      }
      if (!target) {
        focusThreadControl()?.focus({ preventScroll: true });
        return;
      }
      if (typeof target.scrollIntoView === "function") target.scrollIntoView({ block: "center" });
      target.focus({ preventScroll: true });
      showThreadCodingNote(t("chat.coding.located"));
    });
  }
  const coding = createCodingState({
    items: () => processList.items(),
    options: codingOptions,
    hostScope: () => ({ chat: props.group.id, thread: props.thread }),
    fallbackLabel: () => t("chat.coding.backToThread"),
    hasMessage: (origin) => messages().some((message) => message.id === origin),
    onReturnMessage: revealThreadMessage,
    onReturnContainer: () => {
      queueMicrotask(() => focusThreadControl()?.focus({ preventScroll: true }));
    },
  });
  // The Thread header shares one "working" truth with GroupThreadRootBar:
  // either the Thread's main Run is working or a live coding conversation is
  // running in this Thread. Idle Threads stay quiet instead of printing "Idle".
  const hasRunningCoding = () => coding.hostDirectory().active.length > 0;
  const effectiveThreadStatus = (): ChatStatus | null => {
    const recorded = summary()?.status ?? null;
    if (connectionUncertain()) {
      return recorded === "working" ? "idle" : recorded;
    }
    return recorded === "working" || hasRunningCoding() ? "working" : recorded;
  };
  const state = () =>
    botStateOf({
      status: effectiveThreadStatus(),
      waiting:
        status.waiting().length > 0 || status.questionWaiting() || status.credentialWaiting(),
    });
  const statusTone = () =>
    effectiveThreadStatus() !== "working" && summary()?.status === "failed"
      ? "failed"
      : state().tone;
  const statusLabel = () => {
    if (effectiveThreadStatus() !== "working" && summary()?.status === "failed") {
      return t("chat.failed");
    }
    // L1 waits are named by the jump capsule; L2/L3 never draw an isolated
    // "Waiting" label in the Thread head.
    if (state().tone === "attention") return null;
    return state().text;
  };
  // Same-Thread work signal for the bound Task's activity word: its own live
  // Run, the Thread's working status, or a coding conversation running in
  // this Thread. Nothing from another Thread joins this decision.
  const taskWorking = () => {
    if (connectionUncertain()) return false;
    const task = boundTask();
    if (task === null) return false;
    return task.active_run !== null || effectiveThreadStatus() === "working";
  };
  const taskLive = createMemo(() => {
    const task = boundTask();
    if (task === null) return null;
    const runSignals = groupThreadRunSignals(props.group, [props.thread]);
    return resolveTaskLiveInfo({
      task,
      summary: summary(),
      waiting:
        status.waiting().length > 0 ||
        status.questionWaiting() ||
        status.credentialWaiting() ||
        runSignals.waiting,
      groupActiveRun: runSignals.running,
      runningProcesses: processList.running().length,
      liveSourcesReady: loaded() && summary() !== undefined && processList.ready(),
      connectionUncertain: connectionUncertain(),
    });
  });
  // Live projection of the Task bound to this Thread, overlaid on embedded
  // `task_detail` Cards so a Task that completes while the Thread is open flips
  // the original Card in place without changing the Message or its facts.
  const liveTaskStatusEntry = createMemo<TaskStatusEntryHydration | null>(() => {
    const task = boundTask();
    if (!task) return null;
    const threadSummary = summary();
    const live = taskLive();
    const waitingEntries = threadWaitingEntries();
    const bots = view.team.bots() ?? [];
    const assigneeId = task.claimed_by ?? task.assignee ?? undefined;
    const assigneeName = assigneeId ? bots.find((bot) => bot.id === assigneeId)?.name : undefined;
    const unfinishedNeeds = task.needs
      .map((id) => props.tasks.find((candidate) => candidate.task === id))
      .filter(
        (candidate): candidate is TaskView =>
          candidate !== undefined && candidate.state !== "completed",
      );
    const firstWait = [...waitingEntries].sort(
      (left, right) =>
        serverWaitPriority(left.kind) - serverWaitPriority(right.kind) ||
        attentionId(left).localeCompare(attentionId(right)),
    )[0];
    const waitKind =
      firstWait === undefined
        ? undefined
        : firstWait.kind === "control_request"
          ? "control"
          : firstWait.kind;
    const title = sanitizeLiveCardText(
      task.title?.trim() || threadSummary?.thread.preview?.trim() || "",
      120,
    );
    const stateReason = sanitizeLiveCardText(task.state_reason ?? "");
    const lastActivity =
      live?.lastActivity ?? threadSummary?.thread.latest?.at ?? threadSummary?.thread.last_activity;
    return {
      kind: "task",
      task: task.task,
      group: task.group,
      thread: task.thread,
      title,
      group_name: props.group.name,
      group_bot_count: assignableBots(props.group, bots).length,
      state: task.state,
      activity: live?.activity ?? "idle",
      ...(firstWait && waitKind
        ? {
            active_wait: {
              id: attentionId(firstWait),
              kind: waitKind,
              summary: sanitizeLiveCardText(firstWait.detail),
            },
          }
        : {}),
      ...(lastActivity ? { last_activity: lastActivity } : {}),
      ...(stateReason ? { state_reason: stateReason } : {}),
      ...(task.state === "waiting"
        ? {
            waiting_on_count: unfinishedNeeds.length,
            ...(unfinishedNeeds[0]
              ? (() => {
                  const title = sanitizeLiveCardText(
                    unfinishedNeeds[0].title?.trim() ||
                      props.titles?.[unfinishedNeeds[0].thread] ||
                      "",
                    120,
                  );
                  return title ? { waiting_on_title: title } : {};
                })()
              : {}),
          }
        : {}),
      ...(assigneeId ? { assignee_id: assigneeId } : {}),
      ...(assigneeName ? { assignee_name: assigneeName } : {}),
    };
  });
  function taskStatusForThreadMessage(message: Message): TaskStatusHydration | null | undefined {
    const card = message.card;
    if (!card) return undefined;
    if (card.kind === TASK_DETAIL_CARD_KIND) {
      const input = parseTaskDetailCardInput(card);
      const task = boundTask();
      const live = liveTaskStatusEntry();
      if (!input || !task || input.task !== task.task || !live) return undefined;
      return { items: [live], hidden: false };
    }
    const covered = threadTaskStatusCovered();
    const cached = threadTaskStatus();
    const server = message.task_status;
    if (card.kind === TASK_REF_CARD_KIND) {
      const reference = taskRefCardReference(card);
      if (!reference) return undefined;
      const key = `task:${reference.task}`;
      if (covered.has(key)) {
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
        if (covered.has(key)) {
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
    return undefined;
  }
  const taskPresentation = createMemo(() =>
    threadTaskPresentation({
      task: boundTask(),
      working: taskWorking(),
      mobile: view.chrome.mobile() === true,
      rootCollapsible: rootCollapsible(),
      permissions: boundTaskPermissions(),
      live: taskLive(),
      now: now(),
      language: locale(),
    }),
  );
  const taskNotice = () => {
    const presentation = taskPresentation();
    return presentation !== null &&
      (presentation.placement === "notice" || presentation.placement === "fallback")
      ? presentation
      : null;
  };
  const taskNoticeAction = () => {
    const presentation = taskPresentation();
    if (presentation === null || presentation.placement !== "notice") return undefined;
    if (presentation.action === "continue") {
      const task = boundTask();
      const botId = task === null ? null : taskExecutor(task);
      if (task === null || botId === null || identity.botOf(botId) === null) return undefined;
      if (!canPostGroup(props.group, view.workspace.account())) return undefined;
      return {
        labelKey: "chat.activity.continue" as const,
        tone: presentation.actionTone ?? "quiet",
        onClick: () => continueBoundTask(),
        disabled: taskBusy() || busySubmitting() || !threadReady() || foregroundQuestionWait(),
      };
    }
    if (presentation.shortcut === "retry") {
      return {
        labelKey: "task.retry" as const,
        onClick: () => void retryBoundTask(),
        disabled: taskBusy(),
      };
    }
    if (presentation.shortcut === "start") {
      return {
        labelKey: "task.setState.toReady" as const,
        onClick: () => void startBoundTask(),
        disabled: taskBusy(),
      };
    }
    return undefined;
  };
  const [workProgressOpen, setWorkProgressOpen] = createSignal(false);
  let workProgressTrigger: HTMLElement | undefined;
  const workPlans = () => view.session.workPlans;
  const progressSummary = () => {
    const store = workPlans();
    if (store?.hasSurface(props.group.id, props.thread)) {
      return store.summaryOf(props.group.id, props.thread);
    }
    const current = summary();
    if (current?.work_plan) return workPlanSummaryFromPlan(current.work_plan);
    return current?.thread.work_plan_summary ?? null;
  };
  const progressEntries = () => {
    const store = workPlans();
    if (store?.hasSurface(props.group.id, props.thread)) {
      return store.planOf(props.group.id, props.thread)?.entries ?? null;
    }
    return summary()?.work_plan?.entries ?? null;
  };
  const progressNeeds = createMemo(() => {
    const task = boundTask();
    if (!task) return [];
    const needs: TaskView[] = [];
    for (const id of task.needs) {
      const found = props.tasks.find((candidate) => candidate.task === id);
      if (found && found.state !== "completed") needs.push(found);
    }
    return needs;
  });
  const progressWaitingOn = () => progressNeeds().length;
  const progressWaitingTitle = () => {
    const first = progressNeeds()[0];
    return first?.title?.trim() || first?.thread || null;
  };
  const progressTerminal = () =>
    props.group.archived === true || isArchived() || isTerminalTaskState(boundTask()?.state);
  const progressState = (): WorkProgressState => {
    const task = boundTask();
    const recorded = effectiveThreadStatus();
    return workProgressStateOf({
      surface: "thread",
      chatStatus: recorded ?? undefined,
      taskState: task?.state ?? null,
      archived: progressTerminal(),
      activeRun: taskWorking() || recorded === "working",
      waitingOn: progressWaitingOn(),
    });
  };
  const progressVisible = () =>
    taskNotice() === null &&
    workProgressEntryVisible({
      summary: progressSummary(),
      state: progressState(),
      terminal: progressTerminal(),
      waitingOn: progressWaitingOn(),
    });
  const dockProgress = () => (progressVisible() ? progressSummary() : null);
  const noticeProgress = () => {
    if (taskNotice()?.placement !== "notice") return null;
    if (props.group.archived === true || isArchived()) return null;
    const state = progressState();
    if (state === "done" || state === "cancel") return null;
    const current = progressSummary();
    return current && current.total >= 2 ? current : null;
  };
  const progressUpdates = () => workPlans()?.updatesOf(props.group.id, props.thread) ?? [];
  const progressScopeTitle = () => title();
  const progressWhy = () => boundTask()?.state_reason?.trim() ?? "";
  const progressRun = () => {
    const accountId = view.workspace.account().id;
    const readable = (run: string) =>
      canReadRun(messages(), accountId, run) ||
      threadActivities().some((activity) => activity.run === run && activity.acting === accountId);
    const task = boundTask();
    if (task?.active_run) return readable(task.active_run) ? task.active_run : null;
    const active = (props.group.active_runs ?? []).find(
      (run) =>
        run.thread_id === props.thread && (run.status === "running" || run.status === "waiting"),
    );
    if (active) return readable(active.run) ? active.run : null;
    const fallback = threadActivities().find((activity) => readable(activity.run));
    return fallback?.run ?? null;
  };
  const openWorkProgress = (trigger?: HTMLElement) => {
    if (trigger) workProgressTrigger = trigger;
    setWorkProgressOpen(true);
  };
  async function ensureThreadPlan() {
    const store = workPlans();
    if (!store || store.planOf(props.group.id, props.thread)) return;
    const token = store.beginRead(props.group.id, props.thread);
    try {
      const answer = await view.workspace.commands.command("group_threads_list", {
        group: props.group.id,
        threads: [props.thread],
        archived: "include",
      });
      const found = Array.isArray(answer)
        ? answer.find((entry) => entry.thread.id === props.thread)
        : undefined;
      if (found) {
        store.applyRead(token, {
          plan: found.work_plan ?? null,
          summary: found.thread.work_plan_summary ?? null,
        });
      }
    } catch {
      // The panel keeps the summary; reopening retries the detail read.
    }
  }
  async function clearThreadProgress(): Promise<string | null> {
    try {
      await view.workspace.commands.command("work_plan_clear", {
        chat: props.group.id,
        thread: props.thread,
      });
      workPlans()?.clear(props.group.id, props.thread);
      return null;
    } catch (reason) {
      return messageFor(reason);
    }
  }
  createTrackedEffect(() => {
    const current = summary();
    if (current) workPlans()?.seedThread(current);
  });
  createTrackedEffect(() => {
    if (progressSummary() === null) setWorkProgressOpen(false);
  });
  const botPicture = (botId: string) =>
    view.team.bots()?.find((bot) => bot.id === botId)?.picture ?? null;
  const codingActionForThreadMessage = (message: Message) => {
    const hits = coding.hostDirectory().byOrigin.get(message.id) ?? [];
    if (hits.length === 0) return null;
    const scope: CodingScope = {
      chat: props.group.id,
      thread: props.thread,
      originMessage: message.id,
    };
    const title =
      codingOptions().messagePreview?.(message.id) ??
      (hits.length === 1
        ? (hits[0]?.entry.title ?? t("chat.coding.entry"))
        : t("chat.coding.entry"));
    const action = codingMessageAction(
      hits.map((hit) => hit.entry),
      title,
      () => coding.openMessageHits(hits, scope),
    );
    if (action === null) return null;
    const first = hits[0]?.entry;
    const entries = hits.map((hit) => hit.entry);
    const running = entries.find((entry) => entry.status === "running");
    const primary = running ?? first;
    const traceMs =
      primary?.startedAt != null
        ? Math.max(
            0,
            (primary.status === "running" ? Date.now() : (primary.endedAt ?? Date.now())) -
              primary.startedAt,
          )
        : null;
    const minutes = traceMs === null ? null : Math.max(1, Math.round(traceMs / 60_000));
    const duration =
      minutes === null
        ? undefined
        : minutes >= 60
          ? `${Math.floor(minutes / 60)}h ${minutes % 60}m`
          : `${minutes}m`;
    return {
      ...action,
      title: entries.length === 1 ? (primary?.title ?? title) : title,
      toolLabel: primary?.toolLabel ?? "",
      status: running ? ("running" as const) : ("ended" as const),
      duration,
    };
  };
  const [threadMenuOpen, setThreadMenuOpen] = createSignal(false);
  const [threadMenuTrigger, setThreadMenuTrigger] = createSignal<HTMLButtonElement>();
  const copyLinkFeedback = createCopyLinkFeedback();
  const copyThreadLink = () => {
    copyLinkFeedback.copy(buildThreadLink(props.group.id, props.thread, spaceExternalOrigin()));
  };
  createEffect(
    () => [props.group.id, props.thread] as const,
    () => {
      copyLinkFeedback.clear();
    },
  );
  const taskMenuAvailable = () => {
    const task = boundTask();
    const permissions = boundTaskPermissions();
    if (task === null || permissions === null) return false;
    return (
      taskMenuActionCount({
        permissions,
        state: task.state,
        canOpen: false,
        canEdit: props.onEditTask !== undefined,
        hasSource: false,
        canReadHistory: true,
        hasCoding: coding.hostDirectory().entries.length > 0,
      }) >= 1
    );
  };
  // The overflow menu always offers Copy link, so its trigger is always present.
  const threadMenuActions = () => true;
  let handledLocateSeq = 0;
  createEffect(
    () => {
      const request = props.locateMessage;
      if (!request || request.thread !== props.thread || !loaded()) return null;
      return request;
    },
    (request) => {
      if (!request || request.seq === handledLocateSeq) return;
      handledLocateSeq = request.seq;
      untrack(() => {
        props.onLocateMessageHandled?.(request.seq);
        revealThreadMessage(request.message);
      });
    },
  );

  createEffect(
    () => props.focusRequest ?? 0,
    (request) => {
      if (request <= 0) return;
      queueMicrotask(() => {
        if (dockQuestion()) {
          threadRoot
            ?.querySelector<HTMLElement>(
              ".question-dock .question__option, .question-dock .question__text, .question-dock__head",
            )
            ?.focus();
          return;
        }
        composer.focus();
      });
    },
  );

  // A Group Thread reads the page's shared state through the Chat context and
  // overrides only its own Conversation: its Messages, Cards, status, drafts,
  // and send path. The stream and composer below read this nested value.
  const threadContext: ChatViewProps = {
    ...view,
    session: {
      ...view.session,
      conversationId: () => appContextKey(props.group.id, props.thread),
      conversationLoadState: () => (loaded() ? "ready" : error() !== null ? "failed" : "loading"),
      conversationLoaded: () => loaded() || (!loading() && error() === null),
      conversationRevalidating: () => false,
      onRetryConversation: () => {
        view.workspace.commands.reconnectNow?.();
        void load(props.thread, props.group.id);
      },
      hasEarlierMessages: () => hasEarlier(),
      loadingEarlierMessages: () => loadingEarlier(),
      onLoadEarlierMessages: () => loadEarlier,
      messages: () => visibleMessages(),
      groupApprovals: () => threadApprovals(),
      questions: () => threadQuestions(),
      credentials: () => threadCredentials(),
      activities: () => threadActivities(),
      status: () => threadStatus(),
      queue: () => threadQueue(),
      queueBot: () => queueBot(),
      activeWork: () => queueActiveWork.data(),
      submitting: () => busySubmitting() || !threadReady() || foregroundQuestionWait(),
      busy: () =>
        threadStatus() === "working" || threadStatus() === "waiting" || threadQueue() !== null,
      canStop: () => !connectionUncertain() && threadActiveMainRuns().length > 0,
      background: () => summary()?.background,
      canStopWork: () =>
        !connectionUncertain() &&
        (threadActiveMainRuns().length > 0 || canStopBackground(summary()?.background, true)),
      workStopping: workStop.stopping,
      workStopError: workStop.error,
      onStopWork: () => void workStop.stop(),
      onRetryWorkStop: () => void workStop.retry(),
      stopping: () => workStop.stopping(),
      onStop: () => void workStop.stop(),
      activity: () => null,
      stopped: () => view.session.threadStopped?.(props.group.id, props.thread) ?? null,
      focus: () => null,
      waiting: () => null,
      waitingRun: () => null,
      draft: () => draft(),
      edits: () => edits(),
      onDraft: (text) => writeDraft(text),
      onEdit: (text) => writeDraft(text, true),
      onSend: send,
    },
    team: {
      ...view.team,
      bot: () => null,
    },
  };

  // The stream's view port as one stable object of getters, so reading one
  // field never evaluates the others.
  const timelineView: MessageTimelineView = {
    get activities() {
      return threadActivities();
    },
    get thread() {
      return props.thread;
    },
    get otherMemberMainRunning() {
      return hasOtherMemberMainRunning();
    },
    get unreadAfterSeq() {
      return initialReadSeq();
    },
    get tasks() {
      return props.tasks;
    },
    get titles() {
      return props.titles;
    },
    get taskStatusOf() {
      return taskStatusForThreadMessage;
    },
    get hideEmpty() {
      return view.chrome.mobile() === true && rootCollapsible();
    },
    get hideReply() {
      return (
        foregroundQuestionWait() ||
        props.group.archived === true ||
        !canPostGroup(props.group, view.workspace.account())
      );
    },
    get codingAction() {
      return codingActionForThreadMessage;
    },
    get onWorkRowDismissed() {
      return () => composer.focus();
    },
    get a5Phone() {
      return mobile() && phoneLayout();
    },
    get composerStop() {
      return (
        composerStop() &&
        props.group.archived !== true &&
        canPostGroup(props.group, view.workspace.account())
      );
    },
    get workProgressUpdates() {
      return progressUpdates;
    },
    get onOpenWorkProgress() {
      return progressSummary() !== null ? openWorkProgress : undefined;
    },
  };

  // The stream's action port as one stable object so reading an unrelated
  // callback never re-allocates or subscribes to thread readiness signals.
  const timelineActions: MessageTimelineActions = {
    onSend: send,
    onPromoteTask: () => void quickTrackThread(),
    get onEditTask() {
      return props.onEditTask;
    },
    get onTaskChanged() {
      return props.onTaskChanged;
    },
    get onOpenPage() {
      return props.onOpenPage;
    },
    get onSuggest() {
      return threadReady() &&
        !foregroundQuestionWait() &&
        canPostGroup(props.group, view.workspace.account())
        ? (text: string) => {
            composer.edit(text);
            composer.focus();
          }
        : undefined;
    },
    get onPrompt() {
      return threadReady() &&
        !foregroundQuestionWait() &&
        canPostGroup(props.group, view.workspace.account())
        ? composer.appendPrompt
        : undefined;
    },
    onReply: composer.replyTo,
  };

  const rootOriginExtra = (root: Message) => (
    <div class="thread-root__extra" data-thread-root-extra="true">
      <Show when={rootPreview() !== "" && rootPreview() !== title()}>
        <p class="thread-root__body">
          <GroupMentionText
            text={rootPreview()}
            bots={rootMentionBots(root)}
            users={rootMentionUsers(root)}
            allBots={root.all_bots === true}
          />
        </p>
      </Show>
      <Show when={rootImageFiles().length > 0}>
        <div class="thread-root__images">
          <For each={rootImageFiles()}>
            {(file, index) => (
              <button
                type="button"
                class="thread-root__image"
                aria-label={t("chat.file.view", { name: file.name })}
                onClick={(event) =>
                  setRootLightbox({ index: index(), trigger: event.currentTarget })
                }
              >
                <img src={fileThumbUrl(file.id, "md")} alt={file.name} />
              </button>
            )}
          </For>
        </div>
      </Show>
    </div>
  );
  const hasRootExtra = () =>
    (rootPreview() !== "" && rootPreview() !== title()) || rootImageFiles().length > 0;

  const threadAvatarBot = createMemo(() => {
    const task = boundTask();
    const assigned = task?.assignee ? identity.botOf(task.assignee) : null;
    if (assigned) return assigned;
    const root = threadRootMessage();
    if (root?.author.kind === "bot") {
      const author = identity.botOf(root.author.id);
      if (author) return author;
    }
    const all = messages();
    for (let index = all.length - 1; index >= 0; index -= 1) {
      const message = all[index];
      if (message?.author.kind === "bot") {
        const bot = identity.botOf(message.author.id);
        if (bot) return bot;
      }
    }
    const member = props.group.members.find((entry) => entry.member.kind === "bot");
    return member ? identity.botOf(member.member.id) : null;
  });

  function toggleThreadSource() {
    if (rootCollapsible()) setRootExpanded((open) => !open);
    queueMicrotask(() => {
      const stream = threadRoot?.querySelector<HTMLElement>(".chat__stream");
      if (stream) stream.scrollTop = 0;
    });
  }

  const threadSource = (root: Message) => (
    <section
      class="thread-view__source"
      data-thread-source="true"
      data-expanded={rootExpanded() ? "true" : "false"}
      aria-label={t("group.threads.label")}
    >
      <h2 class="thread-view__source-title" data-thread-source-title="true">
        <GroupMentionText
          text={title()}
          bots={rootMentionBots(root)}
          users={rootMentionUsers(root)}
          allBots={root.all_bots === true}
        />
      </h2>
      <div class="thread-view__source-meta" data-thread-source-meta="true">
        <Show when={taskPresentation()?.placement === "rootMeta" ? taskPresentation() : null}>
          {(presentation) => (
            <ThreadTaskStatus presentation={presentation()} taskId={boundTask()?.task} />
          )}
        </Show>
        <span class="thread-view__source-group" data-thread-group-name="true">
          <Show
            when={isExternalOrigin() && props.onGoToGroup !== undefined}
            fallback={props.group.name}
          >
            <button
              type="button"
              class="thread-view__source-group-link"
              aria-label={t("group.thread.goToGroup", { name: props.group.name })}
              onClick={() => props.onGoToGroup?.()}
            >
              {props.group.name}
            </button>
          </Show>
        </span>
        <span class="sep" aria-hidden="true">
          ·
        </span>
        <span class="thread-view__source-who" data-thread-source-who="true">
          <span class="thread-view__source-author">
            {root.author.kind === "bot"
              ? identity.botNameOf(root.author.id)
              : identity.userNameOf(root.author.id)}
          </span>
          <span class="sep" aria-hidden="true">
            ·
          </span>
          <time datetime={root.at}>{timeOfDay(root.at)}</time>
        </span>
      </div>
      <Show when={rootCollapsible() && rootExpanded() && hasRootExtra()}>
        {rootOriginExtra(root)}
      </Show>
      <Show when={rootLightbox()} keyed>
        {(lightbox) => (
          <FileLightbox
            images={rootImageFiles().map((file) => ({
              id: file.id,
              name: file.name,
            }))}
            index={lightbox.index}
            restoreFocus={lightbox.trigger}
            onClose={() => setRootLightbox(null)}
          />
        )}
      </Show>
    </section>
  );

  onSettled(() => {
    const cleanups: Array<() => void> = [];
    const stream = threadRoot?.querySelector<HTMLElement>(".chat__stream") ?? undefined;
    streamElement = stream;
    if (stream) {
      streamPosition = readStreamPosition(stream);
      const onScroll = () => {
        if (streamElement) streamPosition = readStreamPosition(streamElement);
      };
      stream.addEventListener("scroll", onScroll, { passive: true });
      cleanups.push(() => stream.removeEventListener("scroll", onScroll));
      if (typeof ResizeObserver === "function") {
        streamObserver = new ResizeObserver(() => {
          if (!streamElement) return;
          const next = readStreamPosition(streamElement);
          if (next.clientHeight !== streamPosition.clientHeight) {
            const target = compensateStreamPosition(
              streamPosition,
              next.clientHeight,
              next.scrollHeight,
            );
            if (Math.abs(streamElement.scrollTop - target) > 0.5) {
              streamElement.scrollTop = target;
            }
            streamPosition = { ...next, scrollTop: target };
          } else {
            streamPosition = next;
          }
        });
        streamObserver.observe(stream);
        cleanups.push(() => {
          streamObserver?.disconnect();
          streamObserver = undefined;
        });
      }
    }
    return () => {
      for (const cleanup of cleanups) cleanup();
    };
  });

  const ThreadNotices = () => (
    <>
      <Show when={taskNotice()}>
        {(presentation) => (
          <ThreadTaskNotice
            presentation={presentation()}
            taskId={boundTask()?.task}
            kind={presentation().placement === "fallback" ? "fallback" : "notice"}
            action={taskNoticeAction()}
            progress={
              noticeProgress() === null
                ? undefined
                : {
                    done: noticeProgress()!.done,
                    total: noticeProgress()!.total,
                    expanded: workProgressOpen(),
                    onOpen: (trigger) => openWorkProgress(trigger),
                  }
            }
          />
        )}
      </Show>
      <Show when={taskActionError()}>
        {(said) => (
          <Banner tone="error" class="banner--inchat">
            {said()}
          </Banner>
        )}
      </Show>{" "}
      <Show when={props.group.archived === true}>
        <Banner
          tone={props.restoreGroupError ? "error" : "info"}
          role={props.restoreGroupError ? "alert" : "status"}
          class="banner--inchat"
          action={
            <Show
              when={canManageGroup(props.group, view.workspace.account()) && props.onRestoreGroup}
            >
              <Button
                variant="quiet"
                size="sm"
                loading={props.restoringGroup === true}
                disabled={props.restoringGroup === true}
                onClick={() => void props.onRestoreGroup?.()}
              >
                {t("group.archived.restore")}
              </Button>
            </Show>
          }
        >
          {props.restoreGroupError ?? t("group.archived.banner")}
        </Banner>
      </Show>
      <Show when={props.group.archived !== true && isArchived()}>
        <Banner
          tone="info"
          role="status"
          class="banner--inchat"
          action={
            <Show when={canRestoreArchivedThread()}>
              <Button
                variant="quiet"
                size="sm"
                loading={archiveBusy()}
                disabled={archiveBusy()}
                onClick={() => void setThreadArchived(false)}
              >
                {t("thread.archived.unarchive")}
              </Button>
            </Show>
          }
        >
          {t("thread.archived.banner")}
        </Banner>
      </Show>
      <Show when={sendError()}>
        {(said) => (
          <Banner tone="error" class="banner--inchat">
            {said()}
          </Banner>
        )}
      </Show>{" "}
    </>
  );

  return (
    <ChatViewProvider value={threadContext}>
      <section
        id="thread-pane"
        class="thread-view"
        aria-label={title()}
        ref={(element) => {
          threadRoot = element;
          setConversationEl(element);
        }}
      >
        <header class={`thread-view__head${mobile() ? " thread-view__head--mobile" : ""}`}>
          <Show when={!compact() && isExternalOrigin()}>
            <Button
              variant="ghost"
              size="sm"
              icon="chevron-left"
              class="thread-view__origin-back"
              ariaLabel={backLabel()}
              onClick={() => (props.onBackToOrigin ?? props.onClose)()}
            >
              <span class="thread-view__origin-text">
                <span class="thread-view__origin-prefix">{t("group.thread.backPrefix")}</span>
                <Show when={originLabel()}>
                  {(label) => <span class="thread-view__origin-name">{label()}</span>}
                </Show>
              </span>
            </Button>
          </Show>
          <Show when={!compact()}>
            <IconButton
              icon="columns"
              label={props.wide ? t("group.thread.besideAria") : t("group.thread.expand")}
              title={props.wide ? t("group.thread.beside") : t("group.thread.expand")}
              ariaPressed={props.wide}
              class="thread-view__layout"
              onClick={() => props.onToggleWide?.()}
            />
          </Show>
          <Show when={compact()}>
            <IconButton
              icon="chevron-left"
              label={backLabel()}
              class="page__back thread-view__back"
              onClick={() => (props.onBackToOrigin ?? props.onClose)()}
            />
          </Show>
          <Show when={mobile()} fallback={<h2>{title()}</h2>}>
            <button
              type="button"
              class="thread-view__identity"
              aria-label={`${props.group.name} · ${title()}`}
              aria-expanded={rootCollapsible() ? (rootExpanded() ? "true" : "false") : undefined}
              onClick={toggleThreadSource}
            >
              <span class="thread-view__avatar" aria-hidden="true">
                <Show when={threadAvatarBot()} fallback={<Avatar name={props.group.name} small />}>
                  {(bot) => <BotAvatar name={bot().name} picture={bot().picture} size="sm" />}
                </Show>
              </span>
              <span class="thread-view__identity-name">{title()}</span>
            </button>
          </Show>
          <Show when={taskPresentation()?.placement === "head" ? taskPresentation() : null}>
            {(presentation) => (
              <ThreadTaskStatus presentation={presentation()} taskId={boundTask()?.task} />
            )}
          </Show>
          <div class="thread-view__head-actions">
            <Show when={!view.chrome.mobile()}>
              <Show when={threadWaitJump()}>
                {(summary) => <WaitJumpButton summary={summary()} onJump={jumpThreadWait} />}
              </Show>
              <Show when={boundTask() === null}>
                <Show when={statusLabel()}>
                  {(label) => (
                    <span
                      class={`thread-view__status thread-view__status--${statusTone()}`}
                      data-thread-status={statusTone()}
                    >
                      {label()}
                    </span>
                  )}
                </Show>
              </Show>
              {/* The Thread's own processes: the Group container plus this Thread, so
                another Thread's command never shows in this head. */}
              <BackgroundProcessPill
                items={processList.running()}
                commands={view.workspace.commands}
                resetKey={`${props.group.id}/${props.thread}`}
                onOpen={processList.refresh}
                onChanged={processList.refresh}
              />
            </Show>
            <Show when={!compact() && canQuickTrackThread()}>
              <Button
                variant="quiet"
                size="sm"
                icon="kanban"
                class="thread-view__track"
                disabled={taskBusy()}
                onClick={() => void quickTrackThread()}
              >
                {t("task.trackOnBoard")}
              </Button>
            </Show>
            <Show when={!mobile() && !isArchived() && canArchiveThread()}>
              <Button
                variant="quiet"
                size="sm"
                icon="folder"
                class="thread-view__archive"
                loading={archiveBusy()}
                disabled={archiveBusy()}
                onClick={() => void setThreadArchived(true)}
              >
                {t("boards.task.archive")}
              </Button>
            </Show>
            {/* The overflow menu always offers Copy link, so its trigger is
              always present. */}
            <Show when={threadMenuActions()}>
              <div class="thread-view__menu-wrap">
                <IconButton
                  icon="more"
                  label={t("chat.more")}
                  size="sm"
                  class="thread-view__more"
                  ariaHasPopup="menu"
                  ariaExpanded={threadMenuOpen()}
                  ariaControls={threadMenuOpen() ? threadMenuId : undefined}
                  ref={(element) => setThreadMenuTrigger(element)}
                  onClick={() => setThreadMenuOpen((open) => !open)}
                />
                <Show
                  when={taskMenuAvailable() ? boundTask() : null}
                  fallback={
                    <MenuPanel
                      anchor={threadMenuTrigger()}
                      open={threadMenuOpen()}
                      id={threadMenuId}
                      sheet={compact()}
                      onClose={() => setThreadMenuOpen(false)}
                      align="end"
                      minWidth={160}
                      maxWidth={240}
                      class="thread-task-menu"
                      label={t("chat.more")}
                    >
                      <MenuItem
                        icon="link"
                        label={t("page.link.copy")}
                        data-thread-action="copy-link"
                        onSelect={() => copyThreadLink()}
                      />
                      <Show when={compact() && isExternalOrigin() && props.onGoToGroup}>
                        <MenuItem
                          icon="users"
                          label={t("group.thread.goToGroup", { name: props.group.name })}
                          data-thread-action="go-to-group"
                          onSelect={() => {
                            setThreadMenuOpen(false);
                            props.onGoToGroup?.();
                          }}
                        />
                      </Show>
                      <Show when={compact() && canQuickTrackThread()}>
                        <MenuItem
                          icon="kanban"
                          label={t("task.trackOnBoard")}
                          disabled={taskBusy()}
                          data-thread-action="track-on-board"
                          onSelect={() => {
                            setThreadMenuOpen(false);
                            void quickTrackThread();
                          }}
                        />
                      </Show>
                      <Show when={coding.hostDirectory().entries.length > 0}>
                        <MenuItem
                          icon="coding"
                          label={t("chat.coding.entry")}
                          data-thread-action="coding"
                          onSelect={() => {
                            setThreadMenuOpen(false);
                            coding.openHostDirectory();
                          }}
                        />
                      </Show>
                      <Show when={mobile() && !isArchived() && canArchiveThread()}>
                        <MenuItem
                          icon="folder"
                          label={t("boards.task.archive")}
                          disabled={archiveBusy()}
                          data-thread-action="archive"
                          onSelect={() => {
                            setThreadMenuOpen(false);
                            void setThreadArchived(true);
                          }}
                        />
                      </Show>
                    </MenuPanel>
                  }
                >
                  {(task) => (
                    <TaskCardMenu
                      open={threadMenuOpen()}
                      anchor={threadMenuTrigger()}
                      menuId={threadMenuId}
                      menuClass="thread-task-menu"
                      sheet={compact()}
                      align="end"
                      task={task()}
                      title={title()}
                      permissions={boundTaskPermissions()}
                      commands={view.workspace.commands}
                      busy={taskBusy()}
                      onBusyChange={setTaskBusy}
                      canReadHistory={true}
                      onHistory={(next) => {
                        if (boundTask()?.task !== next.task) return;
                        setTaskActionError(null);
                        setHistoryOpen(true);
                      }}
                      onCopyLink={() => copyThreadLink()}
                      hasCoding={coding.hostDirectory().entries.length > 0}
                      onCoding={() => coding.openHostDirectory()}
                      extraAction={
                        compact() && isExternalOrigin() && props.onGoToGroup
                          ? {
                              label: t("group.thread.goToGroup", { name: props.group.name }),
                              icon: "users",
                              dataThreadAction: "go-to-group",
                              onSelect: () => {
                                setThreadMenuOpen(false);
                                props.onGoToGroup?.();
                              },
                            }
                          : undefined
                      }
                      onClose={() => setThreadMenuOpen(false)}
                      onEdit={(next) => props.onEditTask(next)}
                      onSetReady={(next) =>
                        boundTask()?.task === next.task ? startBoundTask() : Promise.resolve()
                      }
                      onChanged={() => {
                        setLocalArchived(null);
                        setTaskActionError(null);
                        props.onTaskChanged();
                      }}
                      onError={(message) => setTaskActionError(message)}
                    />
                  )}
                </Show>
              </div>
            </Show>
            <Show when={!compact()}>
              <IconButton
                icon="x"
                label={
                  props.openedFromBoard ? t("group.thread.backToBoard") : t("group.thread.close")
                }
                class="thread-view__close"
                onClick={() => (props.onCloseToGroup ?? props.onClose)()}
              />
            </Show>
          </div>
        </header>

        <CopyLinkFeedback
          controller={copyLinkFeedback}
          copiedLabel={t("page.link.copied")}
          class="thread-view__copy-feedback"
        />

        <Show when={!mobile()}>
          <ThreadNotices />
        </Show>
        <Show when={historyOpen() && boundTask()}>
          {(task) => (
            <DialogShell
              title={t("task.history")}
              size="sm"
              closeLabel={t("common.close")}
              data-task-history-dialog="true"
              data-task={task().task}
              onClose={() => setHistoryOpen(false)}
            >
              <TaskStateHistoryBody
                history={taskHistory()}
                loading={
                  taskHistoryLoading() || (taskHistory() === null && taskHistoryError() === null)
                }
                error={taskHistoryError()}
                onRetry={retryTaskHistory}
                bots={view.team.bots() ?? []}
                users={view.workspace.users()}
                deletedBots={props.group.deleted_bots}
                accountId={view.workspace.account().id}
                current={task()}
              />
            </DialogShell>
          )}
        </Show>

        <Show when={!groupPhone() && coding.hostDirectory().active.length > 0}>
          <div class="chat__coding-bar">
            <CodingSummaryBar
              entries={coding.hostDirectory().active}
              onOpen={() => coding.openHostDirectory()}
              onOpenEntry={(entry) => coding.openHostEntry(entry)}
            />
          </div>
        </Show>
        <Show when={loaded() && error()}>
          {(said) => (
            <div class="group-threads__empty">
              <p role="alert">{said()}</p>
              <Button onClick={() => void load(props.thread)}>{t("group.threads.retry")}</Button>
            </div>
          )}
        </Show>

        <MessageTimeline
          timeline={timeline}
          identity={identity}
          status={status}
          view={timelineView}
          actions={timelineActions}
          inlineReturns={false}
          leading={() => {
            if (!mobile()) return null;
            const root = threadRootMessage();
            return (
              <>
                {root ? threadSource(root) : null}
                <ThreadNotices />
              </>
            );
          }}
        />
        <div class="dock" ref={setDockEl} data-chat-dock="true">
          <Show when={mobile()}>
            <TimelineReturns timeline={timeline} mobile />
          </Show>
          <Show when={props.group.archived !== true && !isArchived()}>
            <DeferredWakeBar
              chatId={props.group.id}
              threadId={props.thread}
              commands={view.workspace.commands}
            />
          </Show>
          <Show when={mobile() && threadWaitJump()}>
            {(summary) => (
              <div class="chat__offscreen-threads wait-slot" data-offscreen-wait="true">
                <WaitJumpButton summary={summary()} bar onJump={jumpThreadWait} />
              </div>
            )}
          </Show>
          <Show when={blockedQuestion()} keyed>
            {(question) => (
              <div class="thread-view__question-wait" role="status">
                <p>
                  {question.acting === view.workspace.account().id
                    ? t("chat.waiting.question")
                    : t("chat.question.waiting", { name: identity.userNameOf(question.acting) })}
                </p>
                <Show
                  when={
                    canPostGroup(props.group, view.workspace.account()) &&
                    view.session.onRetryQuestions
                  }
                >
                  <Button onClick={() => view.session.onRetryQuestions?.()}>
                    {t("group.threads.retry")}
                  </Button>
                </Show>
              </div>
            )}
          </Show>
          <Show when={unknownQuestion() && dockQuestion() === null && blockedQuestion() === null}>
            <div class="thread-view__question-wait" role="status">
              <p>{t("chat.waiting.question")}</p>
              <Show
                when={
                  canPostGroup(props.group, view.workspace.account()) &&
                  view.session.onRetryQuestions
                }
              >
                <Button onClick={() => view.session.onRetryQuestions?.()}>
                  {t("group.threads.retry")}
                </Button>
              </Show>
            </div>
          </Show>
          <Show when={dockQuestion()} keyed>
            {(question) => (
              <QuestionDock
                question={question}
                viewer={view.workspace.account().id}
                heading={
                  messages().find((message) => message.id === question.message)?.text ||
                  question.input.text
                }
                authorName={identity.botNameOf(question.bot)}
                actingName={identity.userNameOf(question.acting)}
                authorPicture={identity.botOf(question.bot)?.picture}
                count={pendingQuestions().length}
                pending={view.session.decidingQuestion() !== null}
                error={compact() || props.wide ? view.workspace.error() : null}
                onDecide={view.session.onDecideQuestion}
                initialDraft={view.session.questionDrafts()?.[question.question]}
                onDraftChange={(draft) =>
                  view.session.onQuestionDraft?.(
                    untrack(() => question.question),
                    draft,
                  )
                }
              />
            )}
          </Show>
          <Show when={dockProgress()}>
            {(summary) => (
              <WorkProgressDockBar
                summary={summary()}
                state={progressState()}
                waitingOn={progressWaitingOn()}
                waitingTitle={progressWaitingTitle()}
                expanded={workProgressOpen()}
                now={now()}
                onOpen={(trigger) => openWorkProgress(trigger)}
              />
            )}
          </Show>
          <Show
            when={
              props.group.archived !== true && canPostGroup(props.group, view.workspace.account())
            }
          >
            <div class="thread-view__composer">
              <Composer
                identity={identity}
                status={status}
                composer={composer}
                submitting={busySubmitting()}
                placeholder={t(
                  view.chrome.mobile() ? "group.threads.replyPlaceholder" : "group.threads.reply",
                )}
                allowPersonalProviders={view.workspace.allowPersonalProviders()}
                onComposerStopChange={(active) => setComposerStop(active)}
                nextPrompt={nextPrompt}
              />
            </div>
          </Show>
        </div>
        <CodingOverlays
          state={coding}
          commands={view.workspace.commands}
          group
          mobile={view.chrome.mobile() === true}
          botPicture={botPicture}
          loading={processList.loading}
          failure={processList.failure}
          onRetry={processList.refresh}
          hasEarlier={processList.hasEarlier}
          loadingEarlier={processList.loadingEarlier}
          onLoadEarlier={processList.loadEarlier}
          onChanged={processList.refresh}
          fallbackFocus={focusThreadControl}
        />
        <Show when={threadCodingNote()}>
          {(text) => (
            <div class="chat__coding-note" role="status">
              {text()}
            </div>
          )}
        </Show>
        <Show when={workProgressOpen() && progressSummary()}>
          {(summary) => (
            <WorkProgressPanel
              summary={summary()}
              entries={progressEntries()}
              state={progressState()}
              surface="thread"
              scopeTitle={progressScopeTitle()}
              why={progressWhy()}
              waitingOn={progressWaitingOn()}
              waitingTitle={progressWaitingTitle()}
              now={now()}
              boundTask={boundTask() !== null}
              opener={() => workProgressTrigger}
              onOpenRun={
                progressRun() === null
                  ? undefined
                  : (trigger) => {
                      const run = progressRun();
                      if (run !== null && trigger) view.actions.onOpenRun?.(run, trigger);
                    }
              }
              onClear={clearThreadProgress}
              onClose={() => setWorkProgressOpen(false)}
              onNeedPlan={() => void ensureThreadPlan()}
            />
          )}
        </Show>
      </section>
    </ChatViewProvider>
  );
}
