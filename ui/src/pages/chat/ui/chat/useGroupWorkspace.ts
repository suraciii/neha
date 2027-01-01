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
// The Group directory loads one page at a time so a long-lived Group never
// sends its whole Thread history to a single Chat.
export const THREAD_DIRECTORY_PAGE_SIZE = 30;
// The server bounds one `threads` read to this many ids.
const THREAD_SUMMARY_ID_CHUNK = 200;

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

  const [directorySummaries, setDirectorySummaries] = createSignal<ThreadSummary[]>([]);
  const [referencedSummaries, setReferencedSummaries] = createSignal<
    ReadonlyMap<string, ThreadSummary>
  >(new Map());
  // Threads the "mine" filter names. They complete that filter without
  // entering the directory's own pages or another filter's list.
  const [mineSummaries, setMineSummaries] = createSignal<ReadonlyMap<string, ThreadSummary>>(
    new Map(),
  );
  function mergedSummaries(
    base: readonly ThreadSummary[],
    extra: ReadonlyMap<string, ThreadSummary>,
  ): ThreadSummary[] {
    if (extra.size === 0) return [...base];
    const seen = new Set(base.map((item) => item.thread.id));
    const merged = [...base];
    for (const item of extra.values()) {
      if (seen.has(item.thread.id)) continue;
      seen.add(item.thread.id);
      merged.push(item);
    }
    return merged;
  }
  // The directory pages plus the Threads other surfaces named, deduped by
  // Thread id. The directory's own copy wins while it holds the Thread.
  const directoryThreads = createMemo<ThreadSummary[]>(() =>
    mergedSummaries(directorySummaries(), referencedSummaries()),
  );
  // Everything the Group knows: the directory and referenced Threads plus the
  // "mine" filter's own set, for unread, waiting, and background lookups.
  const summaries = createMemo<ThreadSummary[]>(() =>
    mergedSummaries(directoryThreads(), mineSummaries()),
  );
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
  const [summariesHasMore, setSummariesHasMore] = createSignal(false);
  const [summariesLoadingMore, setSummariesLoadingMore] = createSignal(false);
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
  const [archivedThreadsHasMore, setArchivedThreadsHasMore] = createSignal(false);
  const [archivedThreadsLoadingMore, setArchivedThreadsLoadingMore] = createSignal(false);
  // A deep-linked archived Thread read by id, kept beside the archived pages
  // so a first-page refresh never drops it.
  const [pinnedArchived, setPinnedArchived] = createSignal<ThreadSummary | null>(null);
  const [taskForm, setTaskForm] = createSignal<GroupTaskForm | null>(null);
  const [boardFilter, setBoardFilter] = createSignal<TaskFilter>(noTaskFilter());
  const [boardFilterOpen, setBoardFilterOpen] = createSignal(false);
  const [restoringGroup, setRestoringGroup] = createSignal(false);
  const [restoreGroupError, setRestoreGroupError] = createSignal<string | null>(null);
  let appliedSavedGroupViewFor: string | null = null;
  let hydratedGroup: string | null = null;
  let summaryGeneration = 0;
  // Referenced Threads belong to the Group that named them; a switch drops
  // both the map and any read still in flight for the previous Group.
  let referencedGeneration = 0;
  const referencedInFlight = new Set<string>();
  // The ids the latest read asked for. A response that lands after a reference
  // went away must not write that Thread back into the list.
  let referencedWanted = new Set<string>();
  let mineGeneration = 0;
  const mineInFlight = new Set<string>();
  let mineWanted = new Set<string>();
  let summariesCursor: { seq: string; thread: string } | null = null;
  // A synchronous guard: a second click can land before the loading signal
  // renders.
  let loadingMoreThreads = false;
  // Whether a first-page read is in flight. A synchronous guard like the one
  // above, so an older page never races a refresh.
  let loadingThreads = false;
  // The Group the held Threads belong to, so another Group never inherits them.
  const [summariesGroup, setSummariesGroup] = createSignal<string | null>(null);
  let taskGeneration = 0;
  let archivedTaskGeneration = 0;
  let archivedThreadGeneration = 0;
  let archivedThreadsCursor: { seq: string; thread: string } | null = null;
  let loadingMoreArchivedThreads = false;
  const [archivedTasksGroup, setArchivedTasksGroup] = createSignal<string | null>(null);
  const [archivedThreadsGroup, setArchivedThreadsGroup] = createSignal<string | null>(null);
  onCleanup(() => {
    summaryGeneration += 1;
    referencedGeneration += 1;
    taskGeneration += 1;
    archivedTaskGeneration += 1;
    archivedThreadGeneration += 1;
  });

  function resetReferencedSummaries(): void {
    referencedGeneration += 1;
    referencedInFlight.clear();
    referencedWanted = new Set<string>();
    setReferencedSummaries(new Map());
    mineGeneration += 1;
    mineInFlight.clear();
    mineWanted = new Set<string>();
    setMineSummaries(new Map());
  }

  function cursorOf(list: readonly ThreadSummary[]): { seq: string; thread: string } | null {
    const last = list.at(-1);
    if (last === undefined) return null;
    return { seq: last.thread.last_activity_seq, thread: last.thread.id };
  }

  async function loadThreads(group: string): Promise<ThreadSummary[] | null> {
    const current = ++summaryGeneration;
    loadingThreads = true;
    if (group !== untrack(summariesGroup)) {
      setSummariesGroup(group);
      setDirectorySummaries([]);
      setSummariesLoaded(false);
      setSummariesError(null);
      setSummariesHasMore(false);
      setSummariesLoadingMore(false);
      loadingMoreThreads = false;
      summariesCursor = null;
      resetReferencedSummaries();
      const cached = threadCache?.getGroup(group);
      if (cached?.summariesLoaded) {
        setDirectorySummaries(cached.summaries);
        setSummariesLoaded(true);
        setSummariesLoading(false);
        setSummariesHasMore(cached.summaries.length === THREAD_DIRECTORY_PAGE_SIZE);
        summariesCursor = cursorOf(cached.summaries);
        untrack(() => ports.session.onGroupThreadsLoaded()?.(group, cached.summaries));
      }
    }
    // Only a first read has nothing to draw while it waits; a refresh keeps
    // the Threads the reader already sees.
    if (!untrack(summariesLoaded)) setSummariesLoading(true);
    setSummariesError(null);
    // A first-page refresh supersedes an older page read still in flight.
    setSummariesLoadingMore(false);
    loadingMoreThreads = false;
    const token = threadCache?.beginGroupFetch(group, "summaries");
    try {
      const answer = await ports.workspace.commands.command("group_threads_list", {
        group,
        limit: THREAD_DIRECTORY_PAGE_SIZE,
      });
      if (current !== summaryGeneration) return null;
      // An older Space ignores the page size and answers its whole directory;
      // only a page of exactly the page size proves more may exist.
      const list = (Array.isArray(answer) ? answer : []).filter(
        (summary: ThreadSummary) => summary?.thread?.chat === group,
      );
      setDirectorySummaries(list);
      setSummariesHasMore(list.length === THREAD_DIRECTORY_PAGE_SIZE);
      summariesCursor = cursorOf(list);
      ports.session.onGroupThreadsLoaded()?.(group, list);
      setSummariesLoaded(true);
      setSummariesLoading(false);
      setSummariesLoadingMore(false);
      loadingMoreThreads = false;
      loadingThreads = false;
      if (token) threadCache?.commitGroup(group, token, { summaries: list });
      // A refresh keeps the Threads the view holds in step with the Group:
      // their status and background work may have changed even though they
      // are not on the directory's first page.
      void refreshHeldThreadSummaries(group);
      return list;
    } catch (reason) {
      if (isAccessLost(reason)) {
        threadCache?.evictGroup(group);
        threadCache?.evictThreadsByConversation(group);
      }
      if (current !== summaryGeneration) return null;
      if (isAccessLost(reason)) {
        setDirectorySummaries([]);
        setSummariesLoaded(false);
        setSummariesHasMore(false);
        summariesCursor = null;
        resetReferencedSummaries();
      } else if (token) {
        threadCache?.markGroupDirty(group);
      }
      setSummariesError(messageFor(reason));
      setSummariesLoading(false);
      setSummariesLoadingMore(false);
      loadingMoreThreads = false;
      loadingThreads = false;
      return null;
    }
  }

  // Reads the next older page of the directory, appending only Threads the
  // view does not already hold. A refresh or Group switch supersedes it.
  async function loadMoreThreads(group: string): Promise<void> {
    if (group !== untrack(summariesGroup)) return;
    if (loadingMoreThreads || loadingThreads || !untrack(summariesHasMore)) return;
    const cursor = summariesCursor;
    if (cursor === null) return;
    const current = summaryGeneration;
    loadingMoreThreads = true;
    setSummariesLoadingMore(true);
    try {
      const answer = await ports.workspace.commands.command("group_threads_list", {
        group,
        limit: THREAD_DIRECTORY_PAGE_SIZE,
        before_seq: cursor.seq,
        before_thread: cursor.thread,
      });
      if (current !== summaryGeneration) return;
      const page = (Array.isArray(answer) ? answer : []).filter(
        (summary: ThreadSummary) => summary?.thread?.chat === group,
      );
      setDirectorySummaries((existing) => {
        const seen = new Set(existing.map((item) => item.thread.id));
        const next = [...existing];
        for (const summary of page) {
          if (seen.has(summary.thread.id)) continue;
          seen.add(summary.thread.id);
          next.push(summary);
        }
        return next;
      });
      const nextCursor = cursorOf(page);
      if (nextCursor !== null) summariesCursor = nextCursor;
      setSummariesHasMore(page.length === THREAD_DIRECTORY_PAGE_SIZE);
      ports.session.onGroupThreadsLoaded()?.(group, page);
    } catch {
      // An older page that cannot be read keeps the rows and cursor already
      // shown, so the reader can try again.
    } finally {
      if (current === summaryGeneration) {
        loadingMoreThreads = false;
        setSummariesLoadingMore(false);
      }
    }
  }

  // Reads specific Threads by id for surfaces that name them (tasks, the open
  // Thread, unread, waiting, drafts, running processes, active runs).
  // Best-effort: a failed read leaves the Thread out of the merged list. The
  // map keeps only the Threads the current references still name, so a
  // reference that went away leaves the list with it.
  async function loadThreadSummaries(group: string, ids: readonly string[]): Promise<void> {
    const currentGroup = untrack(summariesGroup);
    if (currentGroup !== null && currentGroup !== group) return;
    const wantedIds = new Set(ids.filter((id) => id !== ""));
    referencedWanted = wantedIds;
    const mine = untrack(mineSummaries);
    setReferencedSummaries((existing) => {
      let changed = false;
      const next = new Map<string, ThreadSummary>();
      for (const id of wantedIds) {
        const held = existing.get(id) ?? mine.get(id);
        if (held === undefined) {
          changed = true;
          continue;
        }
        next.set(id, held);
        if (existing.get(id) !== held) changed = true;
      }
      if (next.size !== existing.size) changed = true;
      return changed ? next : existing;
    });
    const directory = new Set(untrack(directorySummaries).map((item) => item.thread.id));
    const referenced = untrack(referencedSummaries);
    const wanted = [...wantedIds].filter(
      (id) => !directory.has(id) && !referenced.has(id) && !referencedInFlight.has(id),
    );
    if (wanted.length === 0) return;
    const generation = referencedGeneration;
    for (let start = 0; start < wanted.length; start += THREAD_SUMMARY_ID_CHUNK) {
      if (generation !== referencedGeneration) return;
      const chunk = wanted.slice(start, start + THREAD_SUMMARY_ID_CHUNK);
      for (const id of chunk) referencedInFlight.add(id);
      try {
        const answer = await ports.workspace.commands.command("group_threads_list", {
          group,
          threads: chunk,
        });
        if (generation !== referencedGeneration) return;
        const list = Array.isArray(answer) ? answer : [];
        if (list.length === 0) continue;
        // An older Space ignores `threads` and answers its whole directory;
        // keep only the Threads this read named.
        const wantedChunk = new Set(chunk);
        const currentWanted = referencedWanted;
        const named = list.filter(
          (summary: ThreadSummary) =>
            summary?.thread?.id !== undefined &&
            wantedChunk.has(summary.thread.id) &&
            currentWanted.has(summary.thread.id) &&
            summary.thread.chat === group,
        );
        if (named.length === 0) continue;
        setReferencedSummaries((existing) => {
          const next = new Map(existing);
          for (const summary of named) next.set(summary.thread.id, summary);
          return next;
        });
        ports.session.onGroupThreadsLoaded()?.(group, named);
      } catch {
        // A failed referenced read leaves its Threads absent; the next read
        // that names them can try again.
      } finally {
        if (generation === referencedGeneration) {
          for (const id of chunk) referencedInFlight.delete(id);
        }
      }
    }
  }

  // Reads the Threads the "mine" filter names, in the same bounded chunks.
  // They live apart from the directory so switching back to All never shows
  // them as extra pages; the map keeps only the current participated ids.
  async function loadMineThreadSummaries(group: string, ids: readonly string[]): Promise<void> {
    const currentGroup = untrack(summariesGroup);
    if (currentGroup !== null && currentGroup !== group) return;
    const wantedIds = new Set(ids.filter((id) => id !== ""));
    mineWanted = wantedIds;
    setMineSummaries((existing) => {
      if (existing.size === 0) return existing;
      let changed = false;
      const next = new Map<string, ThreadSummary>();
      for (const [id, summary] of existing) {
        if (wantedIds.has(id)) next.set(id, summary);
        else changed = true;
      }
      return changed ? next : existing;
    });
    const mine = untrack(mineSummaries);
    const wanted = [...wantedIds].filter((id) => !mine.has(id) && !mineInFlight.has(id));
    if (wanted.length === 0) return;
    const generation = mineGeneration;
    for (let start = 0; start < wanted.length; start += THREAD_SUMMARY_ID_CHUNK) {
      if (generation !== mineGeneration) return;
      const chunk = wanted.slice(start, start + THREAD_SUMMARY_ID_CHUNK);
      for (const id of chunk) mineInFlight.add(id);
      try {
        const answer = await ports.workspace.commands.command("group_threads_list", {
          group,
          threads: chunk,
        });
        if (generation !== mineGeneration) return;
        const list = Array.isArray(answer) ? answer : [];
        if (list.length === 0) continue;
        const wantedChunk = new Set(chunk);
        const currentWanted = mineWanted;
        const named = list.filter(
          (summary: ThreadSummary) =>
            summary?.thread?.id !== undefined &&
            wantedChunk.has(summary.thread.id) &&
            currentWanted.has(summary.thread.id) &&
            summary.thread.chat === group,
        );
        if (named.length === 0) continue;
        setMineSummaries((existing) => {
          const next = new Map(existing);
          for (const summary of named) next.set(summary.thread.id, summary);
          return next;
        });
        ports.session.onGroupThreadsLoaded()?.(group, named);
      } catch {
        // A failed mine read leaves its Threads out of the filter; the next
        // filter change can try again.
      } finally {
        if (generation === mineGeneration) {
          for (const id of chunk) mineInFlight.delete(id);
        }
      }
    }
  }

  // Re-reads the referenced and mine Threads the view already holds, so their
  // status and background work stay current after a directory refresh. The
  // directory's own page is fresh, so those ids are skipped; an entry is
  // updated in place and a refresh never adds a Thread the view stopped naming.
  async function refreshHeldThreadSummaries(group: string): Promise<void> {
    if (group !== untrack(summariesGroup)) return;
    const directory = new Set(untrack(directorySummaries).map((item) => item.thread.id));
    const ids = [
      ...new Set([...untrack(referencedSummaries).keys(), ...untrack(mineSummaries).keys()]),
    ].filter((id) => !directory.has(id));
    if (ids.length === 0) return;
    const referencedGen = referencedGeneration;
    const mineGen = mineGeneration;
    for (let start = 0; start < ids.length; start += THREAD_SUMMARY_ID_CHUNK) {
      if (referencedGen !== referencedGeneration || mineGen !== mineGeneration) return;
      const chunk = ids.slice(start, start + THREAD_SUMMARY_ID_CHUNK);
      const wantedChunk = new Set(chunk);
      try {
        const answer = await ports.workspace.commands.command("group_threads_list", {
          group,
          threads: chunk,
        });
        if (referencedGen !== referencedGeneration || mineGen !== mineGeneration) return;
        const list = Array.isArray(answer) ? answer : [];
        const named = list.filter(
          (summary: ThreadSummary) =>
            summary?.thread?.id !== undefined &&
            wantedChunk.has(summary.thread.id) &&
            summary.thread.chat === group,
        );
        const returned = new Set(named.map((summary) => summary.thread.id));
        const gone = new Set(chunk.filter((id) => !returned.has(id)));
        if (named.length === 0 && gone.size === 0) continue;
        setReferencedSummaries((existing) => {
          let changed = false;
          const next = new Map(existing);
          for (const summary of named) {
            if (!next.has(summary.thread.id)) continue;
            next.set(summary.thread.id, summary);
            changed = true;
          }
          for (const id of gone) {
            if (next.delete(id)) changed = true;
          }
          return changed ? next : existing;
        });
        setMineSummaries((existing) => {
          let changed = false;
          const next = new Map(existing);
          for (const summary of named) {
            if (!next.has(summary.thread.id)) continue;
            next.set(summary.thread.id, summary);
            changed = true;
          }
          for (const id of gone) {
            if (next.delete(id)) changed = true;
          }
          return changed ? next : existing;
        });
        if (named.length > 0) ports.session.onGroupThreadsLoaded()?.(group, named);
      } catch {
        // Keep the held copy when the refresh cannot be read.
      }
    }
  }

  // The Threads the open Group owns. A Group never shows another one's rows,
  // even in the frame before its own read starts.
  function threadView(): {
    threads: ThreadSummary[];
    directoryThreads: ThreadSummary[];
    loaded: boolean;
    loading: boolean;
    error: string | null;
  } {
    const group = ports.team.group()?.id ?? null;
    if (group === null || summariesGroup() !== group) {
      return { threads: [], directoryThreads: [], loaded: false, loading: true, error: null };
    }
    return {
      threads: summaries(),
      directoryThreads: directoryThreads(),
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
      setDirectorySummaries(cached.summaries);
      setSummariesLoaded(true);
      setSummariesLoading(false);
      setSummariesError(null);
      setSummariesHasMore(cached.summaries.length === THREAD_DIRECTORY_PAGE_SIZE);
      summariesCursor = cursorOf(cached.summaries);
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
      setArchivedThreadsHasMore(false);
      setArchivedThreadsLoadingMore(false);
      loadingMoreArchivedThreads = false;
      archivedThreadsCursor = null;
      setPinnedArchived(null);
    }
    const current = ++archivedThreadGeneration;
    setArchivedThreadsLoading(true);
    setArchivedThreadsError(null);
    setArchivedThreadsLoadingMore(false);
    loadingMoreArchivedThreads = false;
    try {
      const answer = await ports.workspace.commands.command("group_threads_list", {
        group,
        archived: "only",
        limit: THREAD_DIRECTORY_PAGE_SIZE,
      });
      if (current !== archivedThreadGeneration) return;
      const list = (Array.isArray(answer) ? answer : []).filter(
        (summary: ThreadSummary) => summary?.thread?.chat === group,
      );
      const pinned = untrack(pinnedArchived);
      const withPinned =
        pinned !== null &&
        pinned.thread.chat === group &&
        !list.some((item) => item.thread.id === pinned.thread.id)
          ? [...list, pinned]
          : list;
      setArchivedThreads(withPinned);
      setArchivedThreadsHasMore(list.length === THREAD_DIRECTORY_PAGE_SIZE);
      archivedThreadsCursor = cursorOf(list);
      setArchivedThreadsLoaded(true);
      setArchivedThreadsLoading(false);
      // The pinned copy is what the deep link read earlier: re-check it against
      // the Space so a restored or deleted Thread leaves the archived list.
      if (pinned !== null) void loadArchivedThread(group, pinned.thread.id);
    } catch (reason) {
      if (current !== archivedThreadGeneration) return;
      setArchivedThreadsError(messageFor(reason));
      setArchivedThreadsLoading(false);
    }
  }

  // Reads the next older page of archived Threads, appending only Threads the
  // view does not already hold.
  async function loadMoreArchivedThreads(group: string): Promise<void> {
    if (group !== untrack(archivedThreadsGroup)) return;
    if (
      loadingMoreArchivedThreads ||
      untrack(archivedThreadsLoading) ||
      !untrack(archivedThreadsHasMore)
    ) {
      return;
    }
    const cursor = archivedThreadsCursor;
    if (cursor === null) return;
    const current = archivedThreadGeneration;
    loadingMoreArchivedThreads = true;
    setArchivedThreadsLoadingMore(true);
    try {
      const answer = await ports.workspace.commands.command("group_threads_list", {
        group,
        archived: "only",
        limit: THREAD_DIRECTORY_PAGE_SIZE,
        before_seq: cursor.seq,
        before_thread: cursor.thread,
      });
      if (current !== archivedThreadGeneration) return;
      const page = (Array.isArray(answer) ? answer : []).filter(
        (summary: ThreadSummary) => summary?.thread?.chat === group,
      );
      setArchivedThreads((existing) => {
        const seen = new Set(existing.map((item) => item.thread.id));
        const next = [...existing];
        for (const summary of page) {
          if (seen.has(summary.thread.id)) continue;
          seen.add(summary.thread.id);
          next.push(summary);
        }
        return next;
      });
      const nextCursor = cursorOf(page);
      if (nextCursor !== null) archivedThreadsCursor = nextCursor;
      setArchivedThreadsHasMore(page.length === THREAD_DIRECTORY_PAGE_SIZE);
    } catch {
      // An older archived page that cannot be read keeps the rows and cursor
      // already shown, so the reader can try again.
    } finally {
      if (current === archivedThreadGeneration) {
        loadingMoreArchivedThreads = false;
        setArchivedThreadsLoadingMore(false);
      }
    }
  }

  // Reads one named Thread regardless of its archive state and keeps it with
  // the archived list, so a deep link to an archived Thread beyond the first
  // archived page still carries its summary and archive state.
  async function loadArchivedThread(group: string, thread: string): Promise<void> {
    const currentGroup = untrack(archivedThreadsGroup);
    if (currentGroup !== null && currentGroup !== group) return;
    if (currentGroup === null) setArchivedThreadsGroup(group);
    try {
      // Only an archived Thread belongs in this list; an active Thread is the
      // referenced read's job and must never be pinned into the Archived filter.
      const answer = await ports.workspace.commands.command("group_threads_list", {
        group,
        archived: "only",
        threads: [thread],
      });
      if (group !== untrack(archivedThreadsGroup)) return;
      const list = Array.isArray(answer) ? answer : [];
      const found = list.find(
        (summary: ThreadSummary) =>
          summary?.thread?.id === thread &&
          summary.thread.chat === group &&
          summary.thread.archived_at != null,
      );
      if (found === undefined) {
        // A pinned Thread that is no longer archived (restored or deleted)
        // leaves the archived list with its pin.
        if (untrack(pinnedArchived)?.thread.id === thread) {
          setPinnedArchived(null);
          setArchivedThreads((existing) => existing.filter((item) => item.thread.id !== thread));
        }
        return;
      }
      setPinnedArchived(found);
      setArchivedThreads((existing) =>
        existing.some((item) => item.thread.id === found.thread.id)
          ? existing
          : [...existing, found],
      );
    } catch {
      // The open Thread keeps its active summary when the lookup cannot be read.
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
        setDirectorySummaries([]);
        setSummariesLoaded(false);
        setSummariesLoading(false);
        setSummariesError(null);
        setSummariesHasMore(false);
        setSummariesLoadingMore(false);
        loadingMoreThreads = false;
        loadingThreads = false;
        summariesCursor = null;
        resetReferencedSummaries();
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
        setArchivedThreadsHasMore(false);
        setArchivedThreadsLoadingMore(false);
        loadingMoreArchivedThreads = false;
        archivedThreadsCursor = null;
        setPinnedArchived(null);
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
    archivedThreadsHasMore,
    archivedThreadsLoaded,
    archivedThreadsLoading,
    archivedThreadsLoadingMore,
    boardFilter,
    boardFilterOpen,
    loadTasks,
    loadThreads,
    loadMoreThreads,
    loadMoreArchivedThreads,
    loadMineThreadSummaries,
    loadThreadSummaries,
    loadArchivedTasks,
    loadArchivedThread,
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
    directoryThreads,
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
  };
}
