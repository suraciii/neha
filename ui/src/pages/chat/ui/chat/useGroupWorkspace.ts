import {
  type Accessor,
  createEffect,
  createMemo,
  createSignal,
  onCleanup,
  type Setter,
  untrack,
} from "solid-js";
import type { Message, TaskView, ThreadSummary, UnreadThreadSummary } from "@/shared/api";
import { noTaskFilter, type TaskFilter } from "@/shared/lib/domain";
import { isAccessLost, messageFor } from "@/shared/lib/errors";
import {
  clearGroupViewRequest,
  type GroupMainView,
  groupViewRequest,
  readGroupViewPreference,
  writeGroupViewPreference,
} from "../../model/groupView";
import type { ThreadCache } from "../../model/threadCache";
import { type ThreadWaiting, waitingByThread } from "../../model/threadWaiting";
import type { ChatViewProps } from "./props";

// The task form a Group Board opens from the Chat: a new Task, a new Task
// started from a root Message, or an edit of an existing one.
export type GroupTaskForm =
  | { mode: "create" }
  | { mode: "create-from-chat"; root: Message }
  | { mode: "edit"; task: TaskView; thenSetReady?: boolean };

export interface ChatGroupWorkspaceOptions {
  groupView: Accessor<GroupMainView>;
  setGroupView: Setter<GroupMainView>;
  threadId: Accessor<string | null>;
  setThreadId: Setter<string | null>;
  setOpenedThreadFromBoard: Setter<boolean>;
  setThreadWide: Setter<boolean>;
  setThreadFocusRequest: Setter<number>;
  setThreadLocateRequest: (value: null) => void;
  streamRoot: () => HTMLElement | undefined;
  resetThreadUpload: () => void;
  openCanvas: () => void;
  closeThread: (restoreFocus?: boolean) => void;
  hasRecordedOverlay: (conversationId: string) => boolean;
  restoreRecordedOverlay: (conversationId: string, retiring: boolean) => void;
  threadCache?: ThreadCache;
}

// Stable empty values a one-to-one Chat reads instead of rebuilding Group
// projections. Sharing them also lets callers compare by identity.
const EMPTY_UNREAD_THREADS: UnreadThreadSummary[] = [];
const EMPTY_WAITING_IDS: ReadonlySet<string> = new Set();
const EMPTY_WAITING_BY_THREAD: ReadonlyMap<string, ThreadWaiting> = new Map();

// The Group workspace behind the Chat: its Thread summaries and unread state,
// its Board Tasks and filter, the Threads/Board workbench reads, and the
// Group-view preference. A one-to-one Chat short-circuits to the stable empty
// projections above and runs no Group effect; only the open Group is read.
export function useGroupWorkspace(ports: ChatViewProps, options: ChatGroupWorkspaceOptions) {
  const {
    groupView,
    setGroupView,
    threadId,
    setThreadId,
    setOpenedThreadFromBoard,
    setThreadWide,
    setThreadFocusRequest,
    setThreadLocateRequest,
    streamRoot,
    resetThreadUpload,
    openCanvas,
    closeThread,
    hasRecordedOverlay,
    restoreRecordedOverlay,
    threadCache,
  } = options;

  const [summaries, setSummaries] = createSignal<ThreadSummary[]>([]);
  // The Group gate. A one-to-one Chat returns before any Thread, approval, or
  // credential read, so mounting it does no Group work and rebuilds nothing.
  const isGroup = () => ports.team.group() != null;
  const unreadThreadList = createMemo(() => {
    if (!isGroup()) return EMPTY_UNREAD_THREADS;
    return Object.values(ports.session.unreadThreads() ?? {});
  });
  // Waiting decisions are the signed-in User's L1 attention entries only;
  // another member's waiting Run never marks a Thread.
  const threadWaitingByThread = createMemo<ReadonlyMap<string, ThreadWaiting>>(() => {
    if (!isGroup()) return EMPTY_WAITING_BY_THREAD;
    return waitingByThread({
      group: ports.team.group(),
      messages: ports.session.messages(),
      entries: ports.workspace.attentionEntries() ?? [],
      summaries: summaries(),
    });
  });
  const waitingThreadIds = createMemo<ReadonlySet<string>>(() => {
    if (!isGroup()) return EMPTY_WAITING_IDS;
    return new Set(threadWaitingByThread().keys());
  });
  // Tracks which unread Thread roots currently rendered in the Group stream
  // have scrolled outside the visible viewport. Roots absent from the loaded
  // message page are always treated as off-screen.
  const [observedOffscreenThreads, setObservedOffscreenThreads] = createSignal<ReadonlySet<string>>(
    new Set<string>(),
  );
  createEffect(
    () => {
      if (!isGroup() || groupView() !== "stream" || ports.chrome.retiring() === true) return null;
      return {
        unreadIds: unreadThreadList()
          .map((entry) => entry.thread)
          .sort()
          .join(","),
        messageCount: ports.session.messages().length,
      };
    },
    (state) => {
      if (state === null) return;
      if (state.unreadIds === "" || typeof IntersectionObserver !== "function") {
        setObservedOffscreenThreads(new Set<string>());
        return;
      }
      const stream = streamRoot()?.querySelector<HTMLElement>(".chat__stream");
      if (!stream) {
        setObservedOffscreenThreads(new Set<string>());
        return;
      }
      const wanted = new Set(state.unreadIds.split(","));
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
    if (!isGroup() || groupView() !== "stream") return EMPTY_UNREAD_THREADS;
    const list = unreadThreadList();
    if (list.length === 0) return EMPTY_UNREAD_THREADS;
    const open = threadId();
    const loadedRoots = new Set(ports.session.messages().map((message) => message.id));
    const observed = observedOffscreenThreads();
    return list.filter(
      (entry) =>
        entry.thread !== open && (!loadedRoots.has(entry.thread) || observed.has(entry.thread)),
    );
  });
  const offscreenHasWaiting = createMemo(() => {
    if (!isGroup()) return false;
    return offscreenUnreadThreads().some((entry) => waitingThreadIds().has(entry.thread));
  });
  // Whether the Threads the view holds came from a successful read. A refresh
  // keeps the rows it shows; only this fact decides what an empty answer means.
  const [summariesLoaded, setSummariesLoaded] = createSignal(false);
  const [summariesLoading, setSummariesLoading] = createSignal(false);
  const [summariesError, setSummariesError] = createSignal<string | null>(null);
  const [tasks, setTasks] = createSignal<TaskView[]>([]);
  const [tasksError, setTasksError] = createSignal<string | null>(null);
  const [archivedTasks, setArchivedTasks] = createSignal<TaskView[]>([]);
  const [archivedTasksLoaded, setArchivedTasksLoaded] = createSignal(false);
  const [archivedTasksLoading, setArchivedTasksLoading] = createSignal(false);
  const [archivedTasksError, setArchivedTasksError] = createSignal<string | null>(null);
  const [archivedThreads, setArchivedThreads] = createSignal<ThreadSummary[]>([]);
  const [archivedThreadsLoaded, setArchivedThreadsLoaded] = createSignal(false);
  const [archivedThreadsLoading, setArchivedThreadsLoading] = createSignal(false);
  const [archivedThreadsError, setArchivedThreadsError] = createSignal<string | null>(null);
  const [taskForm, setTaskForm] = createSignal<GroupTaskForm | null>(null);
  const [boardFilter, setBoardFilter] = createSignal<TaskFilter>(noTaskFilter());
  const [boardFilterOpen, setBoardFilterOpen] = createSignal(false);
  const [restoringGroup, setRestoringGroup] = createSignal(false);
  const [restoreGroupError, setRestoreGroupError] = createSignal<string | null>(null);
  let appliedSavedGroupViewFor: string | null = null;
  let hydratedGroup: string | null = null;
  let summaryGeneration = 0;
  // The Group the held Threads belong to, so another Group never inherits them.
  const [summariesGroup, setSummariesGroup] = createSignal<string | null>(null);
  let taskGeneration = 0;
  let archivedTaskGeneration = 0;
  let archivedThreadGeneration = 0;
  const [archivedTasksGroup, setArchivedTasksGroup] = createSignal<string | null>(null);
  const [archivedThreadsGroup, setArchivedThreadsGroup] = createSignal<string | null>(null);
  onCleanup(() => {
    summaryGeneration += 1;
    taskGeneration += 1;
    archivedTaskGeneration += 1;
    archivedThreadGeneration += 1;
  });
  async function loadThreads(group: string): Promise<ThreadSummary[] | null> {
    const current = ++summaryGeneration;
    if (group !== untrack(summariesGroup)) {
      setSummariesGroup(group);
      setSummaries([]);
      setSummariesLoaded(false);
      setSummariesError(null);
      const cached = threadCache?.getGroup(group);
      if (cached?.summariesLoaded) {
        setSummaries(cached.summaries);
        setSummariesLoaded(true);
        setSummariesLoading(false);
        untrack(() => ports.session.onGroupThreadsLoaded()?.(group, cached.summaries));
      }
    }
    // Only a first read has nothing to draw while it waits; a refresh keeps
    // the Threads the reader already sees.
    if (!untrack(summariesLoaded)) setSummariesLoading(true);
    setSummariesError(null);
    const token = threadCache?.beginGroupFetch(group, "summaries");
    try {
      const answer = await ports.workspace.commands.command("group_threads_list", {
        group,
      });
      if (current !== summaryGeneration) return null;
      const list = Array.isArray(answer) ? answer : [];
      setSummaries(list);
      ports.session.onGroupThreadsLoaded()?.(group, list);
      setSummariesLoaded(true);
      setSummariesLoading(false);
      if (token) threadCache?.commitGroup(group, token, { summaries: list });
      return list;
    } catch (reason) {
      if (isAccessLost(reason)) {
        threadCache?.evictGroup(group);
        threadCache?.evictThreadsByConversation(group);
      }
      if (current !== summaryGeneration) return null;
      if (isAccessLost(reason)) {
        setSummaries([]);
        setSummariesLoaded(false);
      } else if (token) {
        threadCache?.markGroupDirty(group);
      }
      setSummariesError(messageFor(reason));
      setSummariesLoading(false);
      return null;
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

  function applyTaskViewPreference(group: string, loaded: TaskView[], hasArchivedTasks = false) {
    const hasActiveTasks = loaded.some((task) => task.state !== "canceled");
    const hasTasksForView = hasActiveTasks || hasArchivedTasks;
    if (!hasTasksForView && untrack(groupView) === "board") {
      setGroupView("stream");
      writeGroupViewPreference(ports.workspace.account().id, group, "stream");
    }
    const savedView = readGroupViewPreference(ports.workspace.account().id, group);
    if (
      hasTasksForView &&
      appliedSavedGroupViewFor !== group &&
      untrack(groupView) === "stream" &&
      savedView === "board"
    ) {
      appliedSavedGroupViewFor = group;
      setGroupView("board");
    } else if (!hasTasksForView && appliedSavedGroupViewFor !== group && savedView === "board") {
      appliedSavedGroupViewFor = group;
      writeGroupViewPreference(ports.workspace.account().id, group, "stream");
    } else if (appliedSavedGroupViewFor !== group) {
      appliedSavedGroupViewFor = group;
    }
  }

  function hydrateCachedGroup(group: string) {
    if (hydratedGroup === group) return;
    hydratedGroup = group;
    const cached = threadCache?.getGroup(group);
    if (!cached) return;
    if (cached.summariesLoaded) {
      setSummariesGroup(group);
      setSummaries(cached.summaries);
      setSummariesLoaded(true);
      setSummariesLoading(false);
      setSummariesError(null);
      ports.session.onGroupThreadsLoaded()?.(group, cached.summaries);
    }
    if (cached.tasksLoaded) {
      setTasks(cached.tasks);
      setTasksError(null);
      applyTaskViewPreference(group, cached.tasks, ports.team.group()?.has_archived_tasks === true);
    }
  }

  async function loadTasks(group: string) {
    const current = ++taskGeneration;
    setTasksError(null);
    const token = threadCache?.beginGroupFetch(group, "tasks");
    try {
      const answer = await ports.workspace.commands.command("task_list", { group });
      if (current !== taskGeneration) return;
      const loaded = Array.isArray(answer) ? answer : [];
      setTasks(loaded);
      const hasActiveTasks = loaded.some((task) => task.state !== "canceled");
      let hasArchivedTasks =
        ports.team.group()?.has_archived_tasks === true ||
        (untrack(archivedTasksLoaded) && untrack(archivedTasks).length > 0);
      if (!hasActiveTasks && !hasArchivedTasks && untrack(groupView) === "board") {
        await loadArchivedTasks(group, true);
        if (current !== taskGeneration) return;
        hasArchivedTasks = untrack(archivedTasksLoaded) && untrack(archivedTasks).length > 0;
      }
      applyTaskViewPreference(group, loaded, hasArchivedTasks);
      if (token) threadCache?.commitGroup(group, token, { tasks: loaded });
    } catch (reason) {
      if (isAccessLost(reason)) {
        threadCache?.evictGroup(group);
        threadCache?.evictThreadsByConversation(group);
      }
      if (current !== taskGeneration) return;
      if (isAccessLost(reason)) {
        setTasks([]);
      } else if (token) {
        threadCache?.markGroupDirty(group);
      }
      setTasksError(messageFor(reason));
    }
  }

  async function loadArchivedTasks(group: string, force = false) {
    if (
      !force &&
      untrack(archivedTasksGroup) === group &&
      (untrack(archivedTasksLoaded) || untrack(archivedTasksLoading))
    ) {
      return;
    }
    if (group !== untrack(archivedTasksGroup)) {
      setArchivedTasksGroup(group);
      setArchivedTasks([]);
      setArchivedTasksLoaded(false);
      setArchivedTasksError(null);
    }
    const current = ++archivedTaskGeneration;
    setArchivedTasksLoading(true);
    setArchivedTasksError(null);
    try {
      const answer = await ports.workspace.commands.command("task_list", {
        group,
        archived: "only",
      });
      if (current !== archivedTaskGeneration) return;
      const loaded = Array.isArray(answer) ? answer : [];
      setArchivedTasks(loaded);
      setArchivedTasksLoaded(true);
      setArchivedTasksLoading(false);
      if (loaded.some((task) => !task.title?.trim())) {
        void loadArchivedThreads(group);
      }
    } catch (reason) {
      if (current !== archivedTaskGeneration) return;
      setArchivedTasksError(messageFor(reason));
      setArchivedTasksLoading(false);
    }
  }

  async function loadArchivedThreads(group: string, force = false) {
    if (
      !force &&
      untrack(archivedThreadsGroup) === group &&
      (untrack(archivedThreadsLoaded) || untrack(archivedThreadsLoading))
    ) {
      return;
    }
    if (group !== untrack(archivedThreadsGroup)) {
      setArchivedThreadsGroup(group);
      setArchivedThreads([]);
      setArchivedThreadsLoaded(false);
      setArchivedThreadsError(null);
    }
    const current = ++archivedThreadGeneration;
    setArchivedThreadsLoading(true);
    setArchivedThreadsError(null);
    try {
      const answer = await ports.workspace.commands.command("group_threads_list", {
        group,
        archived: "only",
      });
      if (current !== archivedThreadGeneration) return;
      setArchivedThreads(Array.isArray(answer) ? answer : []);
      setArchivedThreadsLoaded(true);
      setArchivedThreadsLoading(false);
    } catch (reason) {
      if (current !== archivedThreadGeneration) return;
      setArchivedThreadsError(messageFor(reason));
      setArchivedThreadsLoading(false);
    }
  }

  // The Group the view's own controls were reset for. A refresh replaces the
  // Group object without the reader leaving it, so an open Thread must survive
  // the new object: only a different Group resets the view.
  let groupIdentity: string | null | undefined;
  createEffect(
    () => {
      const group = ports.team.group()?.id ?? null;
      // A one-to-one Chat that never showed a Group runs no Group reset. Once
      // a Group leaves, the reset below still runs once to clear its state.
      if (group === null && (groupIdentity === undefined || groupIdentity === null)) return null;
      return [
        group,
        ports.session.conversationId(),
        ports.chrome.retiring() === true,
        groupViewRequest(),
        ports.workspace.account().id,
      ] as const;
    },
    (state) => {
      if (state === null) return;
      const [group, conversationId, retiring, asked, accountId] = state;
      const known = groupIdentity;
      groupIdentity = group;
      const different = known !== group;
      if (different) {
        if (known != null) resetThreadUpload();
        // A search result or another surface may have asked for a view by
        // group and view directly. It wins over the stored preference and does
        // not depend on that preference having reached localStorage.
        const matching = asked !== null && group !== null && asked.group === group;
        const requested = matching ? asked.view : "stream";
        if (matching) clearGroupViewRequest();
        // Canvas is a modal document now: a request opens it over the group
        // without replacing the selected conversation view.
        if (requested === "canvas") {
          setGroupView("stream");
          if (group !== null) untrack(openCanvas);
        } else {
          const saved =
            !matching && group !== null ? readGroupViewPreference(accountId, group) : "stream";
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
        taskGeneration += 1;
        archivedTaskGeneration += 1;
        archivedThreadGeneration += 1;
        setSummariesGroup(null);
        setSummaries([]);
        setSummariesLoaded(false);
        setSummariesLoading(false);
        setSummariesError(null);
        setTasks([]);
        setArchivedTasksGroup(null);
        setArchivedTasks([]);
        setArchivedTasksLoaded(false);
        setArchivedTasksLoading(false);
        setArchivedTasksError(null);
        setArchivedThreadsGroup(null);
        setArchivedThreads([]);
        setArchivedThreadsLoaded(false);
        setArchivedThreadsLoading(false);
        setArchivedThreadsError(null);
        setTaskForm(null);
        hydratedGroup = null;
        if (group !== null) untrack(() => hydrateCachedGroup(group));
      }
      // A deep link records the Thread it opens in history after the Group
      // arrives, so every answer about the Group offers to restore it. A Group
      // refreshed in place leaves an open Thread open.
      if (hasRecordedOverlay(conversationId)) restoreRecordedOverlay(conversationId, retiring);
      else if (different) setThreadId(null);
    },
  );
  // A search result or another surface asks the open Group to show a view. The
  // request lands here so the mounted Chat changes in place instead of waiting
  // for the next mount to read the preference.
  createEffect(
    () => {
      const group = ports.team.group()?.id ?? null;
      if (group === null) return null;
      return {
        asked: groupViewRequest(),
        group,
        thread: untrack(() => threadId()),
      };
    },
    (asked) => {
      if (asked === null || asked.asked === null || asked.asked.group !== asked.group) return;
      clearGroupViewRequest();
      if (asked.asked.view === "canvas") {
        // Keep the conversation and Thread behind the Canvas, exactly as open.
        untrack(openCanvas);
        return;
      }
      if (asked.thread !== null) closeThread(false);
      setGroupView(
        asked.asked.view === "threads"
          ? "threads"
          : asked.asked.view === "board"
            ? "board"
            : "stream",
      );
    },
  );

  return {
    archivedTasks,
    archivedTasksError,
    archivedTasksLoaded,
    archivedTasksLoading,
    archivedThreads,
    archivedThreadsError,
    archivedThreadsLoaded,
    archivedThreadsLoading,
    boardFilter,
    boardFilterOpen,
    loadTasks,
    loadThreads,
    loadArchivedTasks,
    loadArchivedThreads,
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
    taskForm,
    tasks,
    tasksError,
    threadView,
    threadWaitingByThread,
    unreadThreadList,
    waitingThreadIds,
  };
}
