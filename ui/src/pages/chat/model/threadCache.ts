// The bounded, in-memory snapshots of the Group Threads, Group workspace
// lists, and Board Task Threads the reader visited. Switching back hydrates
// the last authoritative read before a silent revalidation refreshes it.
// Snapshots hold only plain JSON metadata: no Blob, Object URL, DOM node, or
// persisted browser storage.
import type {
  Approval,
  ApprovalAudienceView,
  Message,
  QuestionView,
  RunWait,
  TaskView,
  ThreadSummary,
} from "@/shared/api";

export const MAX_CACHED_THREADS = 24;
export const MAX_CACHED_THREAD_MESSAGES = 100;
export const MAX_CACHED_GROUPS = 20;

export type ThreadContainerKind = "chat" | "group" | "board";

export interface ThreadCacheLimits {
  maxThreads: number;
  maxMessages: number;
  maxGroups: number;
}

export interface ThreadSnapshot {
  conversationId: string;
  threadId: string;
  /** Latest non-optimistic, non-detached Messages, bounded by maxMessages. */
  messages: Message[];
  hasEarlierMessages: boolean;
  olderCursor: string | null;
  /** Card state a Task Thread paints beside its Messages; metadata only. */
  approvals: Array<Approval | ApprovalAudienceView>;
  questions: QuestionView[];
  wait: RunWait | null;
  runBot: string | null;
  revalidatedAt: number;
  dirty: boolean;
  /** A gap may exist until a full read covers it, so live appends stop. */
  gapped: boolean;
  fetchSeq: number;
}

export interface ThreadSnapshotDraft {
  kind?: ThreadContainerKind;
  messages: readonly Message[];
  hasEarlierMessages: boolean;
  olderCursor: string | null;
  /** Omitted card fields keep the cached snapshot's cards. */
  approvals?: readonly (Approval | ApprovalAudienceView)[];
  questions?: readonly QuestionView[];
  wait?: RunWait | null;
  runBot?: string | null;
  /** Deep-linked Messages prepended ahead of the loaded page; never cached. */
  detachedMessageIds?: readonly string[];
  dirty?: boolean;
  gapped?: boolean;
}

export interface ThreadCacheToken {
  conversationId: string;
  threadId: string;
  epoch: number;
  invalidationVersion: number;
  conversationInvalidationVersion: number;
  fetchSeq: number;
  mutationVersion: number;
  gapEpoch: number;
}

export interface ThreadCardSnapshot {
  approvals: Array<Approval | ApprovalAudienceView>;
  questions: QuestionView[];
  wait: RunWait | null;
  runBot: string | null;
}

export interface GroupSnapshot {
  groupId: string;
  summaries: ThreadSummary[];
  tasks: TaskView[];
  summariesLoaded: boolean;
  tasksLoaded: boolean;
  revalidatedAt: number;
  dirty: boolean;
  fetchSeq: number;
}

export interface GroupSnapshotDraft {
  summaries?: readonly ThreadSummary[];
  tasks?: readonly TaskView[];
}

export type GroupFetchPart = "summaries" | "tasks";

export interface GroupCacheToken {
  groupId: string;
  part: GroupFetchPart;
  epoch: number;
  invalidationVersion: number;
  fetchSeq: number;
  mutationVersion: number;
  gapEpoch: number;
}

export interface ThreadCache {
  getThread(conversationId: string, threadId: string): ThreadSnapshot | undefined;
  saveThread(conversationId: string, threadId: string, draft: ThreadSnapshotDraft): ThreadSnapshot;
  beginThreadFetch(
    conversationId: string,
    threadId: string,
    kind?: ThreadContainerKind,
  ): ThreadCacheToken;
  isThreadCurrent(token: ThreadCacheToken): boolean;
  isThreadSuperseded(token: ThreadCacheToken): boolean;
  isThreadInvalidated(token: ThreadCacheToken): boolean;
  hasNewerThreadMutations(token: ThreadCacheToken): boolean;
  commitThread(
    conversationId: string,
    threadId: string,
    token: ThreadCacheToken,
    draft: ThreadSnapshotDraft,
  ): boolean;
  /** Updates only the card fields of an existing snapshot; never resurrects it. */
  saveThreadCards(conversationId: string, threadId: string, cards: ThreadCardSnapshot): boolean;
  appendLiveMessage(conversationId: string, threadId: string, message: Message): boolean;
  markThreadDirty(conversationId: string, threadId: string): void;
  evictThread(conversationId: string, threadId: string): void;
  evictThreadsByConversation(conversationId: string): void;
  /** Evicts cached Threads and in-flight fetches for containers of `kind` absent from the readable list. */
  evictMissingThreads(kind: ThreadContainerKind, readableConversationIds: Iterable<string>): void;
  getGroup(groupId: string): GroupSnapshot | undefined;
  saveGroup(groupId: string, draft: GroupSnapshotDraft): GroupSnapshot;
  beginGroupFetch(groupId: string, part?: GroupFetchPart): GroupCacheToken;
  isGroupCurrent(token: GroupCacheToken): boolean;
  isGroupSuperseded(token: GroupCacheToken): boolean;
  isGroupInvalidated(token: GroupCacheToken): boolean;
  commitGroup(groupId: string, token: GroupCacheToken, draft: GroupSnapshotDraft): boolean;
  markGroupDirty(groupId: string): void;
  evictGroup(groupId: string): void;
  /** Evicts cached Group workspace snapshots and in-flight fetches absent from the readable list. */
  evictMissingGroups(readableGroupIds: Iterable<string>): void;
  markAllGapped(): void;
  reset(): void;
  invalidationVersion(conversationId: string, threadId: string): number;
  fetchSeq(conversationId: string, threadId: string): number;
  groupInvalidationVersion(groupId: string): number;
  groupFetchSeq(groupId: string, part?: GroupFetchPart): number;
  size(): number;
  groupSize(): number;
}

interface ThreadVersionState {
  invalidationVersion: number;
  fetchSeq: number;
  mutationVersion: number;
}

interface GroupVersionState {
  invalidationVersion: number;
  summariesFetchSeq: number;
  tasksFetchSeq: number;
  mutationVersion: number;
}

export function threadCacheKey(conversationId: string, threadId: string): string {
  return `${conversationId}/${threadId}`;
}

function clampLimit(value: number, fallback: number): number {
  if (!Number.isFinite(value) || value < 0) return fallback;
  return Math.floor(value);
}

function cloneThread(entry: ThreadSnapshot): ThreadSnapshot {
  return {
    ...entry,
    messages: [...entry.messages],
    approvals: [...entry.approvals],
    questions: [...entry.questions],
  };
}

function cloneGroup(entry: GroupSnapshot): GroupSnapshot {
  return {
    ...entry,
    summaries: [...entry.summaries],
    tasks: [...entry.tasks],
  };
}

export function createThreadCache(limits: Partial<ThreadCacheLimits> = {}): ThreadCache {
  const maxThreads = clampLimit(limits.maxThreads ?? MAX_CACHED_THREADS, MAX_CACHED_THREADS);
  const maxMessages = clampLimit(
    limits.maxMessages ?? MAX_CACHED_THREAD_MESSAGES,
    MAX_CACHED_THREAD_MESSAGES,
  );
  const maxGroups = clampLimit(limits.maxGroups ?? MAX_CACHED_GROUPS, MAX_CACHED_GROUPS);
  const threads = new Map<string, ThreadSnapshot>();
  const threadVersions = new Map<string, ThreadVersionState>();
  const conversationInvalidations = new Map<string, number>();
  const conversationKinds = new Map<string, ThreadContainerKind>();
  const groups = new Map<string, GroupSnapshot>();
  const groupVersions = new Map<string, GroupVersionState>();
  let epoch = 0;
  let gapEpoch = 0;

  function threadVersion(key: string): ThreadVersionState {
    let version = threadVersions.get(key);
    if (!version) {
      version = { invalidationVersion: 0, fetchSeq: 0, mutationVersion: 0 };
      threadVersions.set(key, version);
    }
    return version;
  }

  function groupVersion(groupId: string): GroupVersionState {
    let version = groupVersions.get(groupId);
    if (!version) {
      version = {
        invalidationVersion: 0,
        summariesFetchSeq: 0,
        tasksFetchSeq: 0,
        mutationVersion: 0,
      };
      groupVersions.set(groupId, version);
    }
    return version;
  }

  function buildThread(
    conversationId: string,
    threadId: string,
    draft: ThreadSnapshotDraft,
    existing: ThreadSnapshot | undefined,
    options: { dirty: boolean; gapped: boolean; fetchSeq: number },
  ): ThreadSnapshot {
    const detachedSet = new Set(draft.detachedMessageIds ?? []);
    const clean = draft.messages.filter(
      (message) => message.seq !== "optimistic" && !detachedSet.has(message.id),
    );
    let messages = clean;
    let hasEarlierMessages = draft.hasEarlierMessages;
    let olderCursor = draft.olderCursor;
    if (clean.length > maxMessages) {
      messages = maxMessages === 0 ? [] : clean.slice(-maxMessages);
      hasEarlierMessages = true;
      olderCursor = messages[0]?.seq ?? null;
    }
    return {
      conversationId,
      threadId,
      messages,
      hasEarlierMessages,
      olderCursor,
      approvals:
        draft.approvals !== undefined ? [...draft.approvals] : [...(existing?.approvals ?? [])],
      questions:
        draft.questions !== undefined ? [...draft.questions] : [...(existing?.questions ?? [])],
      wait: draft.wait !== undefined ? draft.wait : (existing?.wait ?? null),
      runBot: draft.runBot !== undefined ? draft.runBot : (existing?.runBot ?? null),
      revalidatedAt: Date.now(),
      dirty: options.dirty,
      gapped: options.gapped,
      fetchSeq: options.fetchSeq,
    };
  }

  function evictThreadKey(key: string): void {
    threads.delete(key);
    threadVersion(key).invalidationVersion += 1;
  }

  function evictThread(conversationId: string, threadId: string): void {
    evictThreadKey(threadCacheKey(conversationId, threadId));
  }

  function enforceThreadLimit(): void {
    while (threads.size > maxThreads) {
      const oldest = threads.keys().next().value as string | undefined;
      if (oldest === undefined) break;
      evictThreadKey(oldest);
    }
  }

  function evictGroupKey(groupId: string): void {
    groups.delete(groupId);
    groupVersion(groupId).invalidationVersion += 1;
  }

  function enforceGroupLimit(): void {
    while (groups.size > maxGroups) {
      const oldest = groups.keys().next().value as string | undefined;
      if (oldest === undefined) break;
      evictGroupKey(oldest);
    }
  }

  function getThread(conversationId: string, threadId: string): ThreadSnapshot | undefined {
    const key = threadCacheKey(conversationId, threadId);
    const entry = threads.get(key);
    if (!entry) return undefined;
    threads.delete(key);
    threads.set(key, entry);
    return cloneThread(entry);
  }

  function saveThread(
    conversationId: string,
    threadId: string,
    draft: ThreadSnapshotDraft,
  ): ThreadSnapshot {
    if (draft.kind !== undefined) conversationKinds.set(conversationId, draft.kind);
    const key = threadCacheKey(conversationId, threadId);
    const existing = threads.get(key);
    const version = threadVersion(key);
    version.mutationVersion += 1;
    const entry = buildThread(conversationId, threadId, draft, existing, {
      dirty: draft.dirty ?? false,
      gapped: draft.gapped ?? existing?.gapped ?? false,
      fetchSeq: version.fetchSeq,
    });
    threads.delete(key);
    threads.set(key, entry);
    enforceThreadLimit();
    return cloneThread(entry);
  }

  function beginThreadFetch(
    conversationId: string,
    threadId: string,
    kind?: ThreadContainerKind,
  ): ThreadCacheToken {
    if (kind !== undefined) conversationKinds.set(conversationId, kind);
    const key = threadCacheKey(conversationId, threadId);
    const version = threadVersion(key);
    version.fetchSeq += 1;
    return {
      conversationId,
      threadId,
      epoch,
      invalidationVersion: version.invalidationVersion,
      conversationInvalidationVersion: conversationInvalidations.get(conversationId) ?? 0,
      fetchSeq: version.fetchSeq,
      mutationVersion: version.mutationVersion,
      gapEpoch,
    };
  }

  function isThreadInvalidated(token: ThreadCacheToken): boolean {
    if (token.epoch !== epoch) return true;
    if (
      (conversationInvalidations.get(token.conversationId) ?? 0) !==
      token.conversationInvalidationVersion
    ) {
      return true;
    }
    const version = threadVersions.get(threadCacheKey(token.conversationId, token.threadId));
    if (!version) return true;
    return version.invalidationVersion !== token.invalidationVersion;
  }

  function isThreadCurrent(token: ThreadCacheToken): boolean {
    if (token.epoch !== epoch) return false;
    if (isThreadInvalidated(token)) return false;
    const version = threadVersions.get(threadCacheKey(token.conversationId, token.threadId));
    return version !== undefined && version.fetchSeq === token.fetchSeq;
  }

  function isThreadSuperseded(token: ThreadCacheToken): boolean {
    if (token.epoch !== epoch) return false;
    if (isThreadInvalidated(token)) return false;
    const version = threadVersions.get(threadCacheKey(token.conversationId, token.threadId));
    return version !== undefined && version.fetchSeq !== token.fetchSeq;
  }

  function hasNewerThreadMutations(token: ThreadCacheToken): boolean {
    if (token.epoch !== epoch) return true;
    if (token.gapEpoch !== gapEpoch) return true;
    const version = threadVersions.get(threadCacheKey(token.conversationId, token.threadId));
    return version === undefined || version.mutationVersion !== token.mutationVersion;
  }

  function commitThread(
    conversationId: string,
    threadId: string,
    token: ThreadCacheToken,
    draft: ThreadSnapshotDraft,
  ): boolean {
    if (token.conversationId !== conversationId || token.threadId !== threadId) return false;
    if (!isThreadCurrent(token)) return false;
    if (draft.kind !== undefined) conversationKinds.set(conversationId, draft.kind);
    const key = threadCacheKey(conversationId, threadId);
    const existing = threads.get(key);
    const version = threadVersion(key);
    const gappedDuringFetch = token.gapEpoch !== gapEpoch;
    const mutatedDuringFetch = version.mutationVersion !== token.mutationVersion;
    const entry = buildThread(conversationId, threadId, draft, existing, {
      dirty: gappedDuringFetch || mutatedDuringFetch || (draft.dirty ?? false),
      gapped: gappedDuringFetch || (draft.gapped ?? false),
      fetchSeq: token.fetchSeq,
    });
    threads.delete(key);
    threads.set(key, entry);
    enforceThreadLimit();
    return true;
  }

  function saveThreadCards(
    conversationId: string,
    threadId: string,
    cards: ThreadCardSnapshot,
  ): boolean {
    const key = threadCacheKey(conversationId, threadId);
    const entry = threads.get(key);
    if (!entry) return false;
    threadVersion(key).mutationVersion += 1;
    entry.approvals = [...cards.approvals];
    entry.questions = [...cards.questions];
    entry.wait = cards.wait;
    entry.runBot = cards.runBot;
    entry.dirty = true;
    return true;
  }

  function appendLiveMessage(conversationId: string, threadId: string, message: Message): boolean {
    const key = threadCacheKey(conversationId, threadId);
    const entry = threads.get(key);
    if (!entry) {
      const version = threadVersions.get(key);
      if (version) version.mutationVersion += 1;
      return false;
    }
    threadVersion(key).mutationVersion += 1;
    entry.dirty = true;
    if (entry.gapped || message.seq === "optimistic") return false;
    if (entry.messages.some((known) => known.id === message.id)) return false;
    const next = [...entry.messages, message];
    if (next.length > maxMessages) {
      const kept = maxMessages === 0 ? [] : next.slice(-maxMessages);
      entry.messages = kept;
      entry.hasEarlierMessages = true;
      entry.olderCursor = kept[0]?.seq ?? null;
    } else {
      entry.messages = next;
    }
    return true;
  }

  function markThreadDirty(conversationId: string, threadId: string): void {
    const key = threadCacheKey(conversationId, threadId);
    const entry = threads.get(key);
    const version = threadVersions.get(key);
    if (!entry && !version) return;
    threadVersion(key).mutationVersion += 1;
    if (entry) entry.dirty = true;
  }

  function evictThreadsByConversation(conversationId: string): void {
    conversationInvalidations.set(
      conversationId,
      (conversationInvalidations.get(conversationId) ?? 0) + 1,
    );
    const prefix = `${conversationId}/`;
    const keys = new Set<string>();
    for (const key of threads.keys()) {
      if (key.startsWith(prefix)) keys.add(key);
    }
    for (const key of threadVersions.keys()) {
      if (key.startsWith(prefix)) keys.add(key);
    }
    for (const key of keys) evictThreadKey(key);
  }

  function evictMissingThreads(
    kind: ThreadContainerKind,
    readableConversationIds: Iterable<string>,
  ): void {
    const readable = new Set(readableConversationIds);
    for (const [conversationId, recordedKind] of [...conversationKinds.entries()]) {
      if (recordedKind !== kind || readable.has(conversationId)) continue;
      evictThreadsByConversation(conversationId);
      conversationKinds.delete(conversationId);
    }
  }

  function getGroup(groupId: string): GroupSnapshot | undefined {
    const entry = groups.get(groupId);
    if (!entry) return undefined;
    groups.delete(groupId);
    groups.set(groupId, entry);
    return cloneGroup(entry);
  }

  function saveGroup(groupId: string, draft: GroupSnapshotDraft): GroupSnapshot {
    conversationKinds.set(groupId, "group");
    const existing = groups.get(groupId);
    const version = groupVersion(groupId);
    version.mutationVersion += 1;
    const entry: GroupSnapshot = {
      groupId,
      summaries:
        draft.summaries !== undefined ? [...draft.summaries] : [...(existing?.summaries ?? [])],
      tasks: draft.tasks !== undefined ? [...draft.tasks] : [...(existing?.tasks ?? [])],
      summariesLoaded: draft.summaries !== undefined ? true : (existing?.summariesLoaded ?? false),
      tasksLoaded: draft.tasks !== undefined ? true : (existing?.tasksLoaded ?? false),
      revalidatedAt: Date.now(),
      dirty: false,
      fetchSeq: Math.max(version.summariesFetchSeq, version.tasksFetchSeq),
    };
    groups.delete(groupId);
    groups.set(groupId, entry);
    enforceGroupLimit();
    return cloneGroup(entry);
  }

  function beginGroupFetch(groupId: string, part: GroupFetchPart = "summaries"): GroupCacheToken {
    conversationKinds.set(groupId, "group");
    const version = groupVersion(groupId);
    if (part === "summaries") version.summariesFetchSeq += 1;
    else version.tasksFetchSeq += 1;
    const fetchSeq = part === "summaries" ? version.summariesFetchSeq : version.tasksFetchSeq;
    return {
      groupId,
      part,
      epoch,
      invalidationVersion: version.invalidationVersion,
      fetchSeq,
      mutationVersion: version.mutationVersion,
      gapEpoch,
    };
  }

  function isGroupInvalidated(token: GroupCacheToken): boolean {
    if (token.epoch !== epoch) return true;
    const version = groupVersions.get(token.groupId);
    if (!version) return true;
    return version.invalidationVersion !== token.invalidationVersion;
  }

  function isGroupCurrent(token: GroupCacheToken): boolean {
    if (token.epoch !== epoch) return false;
    if (isGroupInvalidated(token)) return false;
    const version = groupVersions.get(token.groupId);
    if (!version) return false;
    const currentSeq =
      token.part === "summaries" ? version.summariesFetchSeq : version.tasksFetchSeq;
    return currentSeq === token.fetchSeq;
  }

  function isGroupSuperseded(token: GroupCacheToken): boolean {
    if (token.epoch !== epoch) return false;
    if (isGroupInvalidated(token)) return false;
    const version = groupVersions.get(token.groupId);
    if (!version) return false;
    const currentSeq =
      token.part === "summaries" ? version.summariesFetchSeq : version.tasksFetchSeq;
    return currentSeq !== token.fetchSeq;
  }

  function commitGroup(
    groupId: string,
    token: GroupCacheToken,
    draft: GroupSnapshotDraft,
  ): boolean {
    if (token.groupId !== groupId || !isGroupCurrent(token)) return false;
    conversationKinds.set(groupId, "group");
    const existing = groups.get(groupId);
    const version = groupVersion(groupId);
    const mutatedDuringFetch = version.mutationVersion !== token.mutationVersion;
    const gapDuringFetch = token.gapEpoch !== gapEpoch;
    const entry: GroupSnapshot = {
      groupId,
      summaries:
        draft.summaries !== undefined ? [...draft.summaries] : [...(existing?.summaries ?? [])],
      tasks: draft.tasks !== undefined ? [...draft.tasks] : [...(existing?.tasks ?? [])],
      summariesLoaded: draft.summaries !== undefined ? true : (existing?.summariesLoaded ?? false),
      tasksLoaded: draft.tasks !== undefined ? true : (existing?.tasksLoaded ?? false),
      revalidatedAt: Date.now(),
      dirty: mutatedDuringFetch || gapDuringFetch,
      fetchSeq: Math.max(existing?.fetchSeq ?? 0, token.fetchSeq),
    };
    groups.delete(groupId);
    groups.set(groupId, entry);
    enforceGroupLimit();
    return true;
  }

  function markGroupDirty(groupId: string): void {
    const entry = groups.get(groupId);
    const version = groupVersions.get(groupId);
    if (!entry && !version) return;
    groupVersion(groupId).mutationVersion += 1;
    if (entry) entry.dirty = true;
  }

  function evictGroup(groupId: string): void {
    evictGroupKey(groupId);
  }

  function evictMissingGroups(readableGroupIds: Iterable<string>): void {
    const readable = new Set(readableGroupIds);
    for (const groupId of new Set<string>([...groups.keys(), ...groupVersions.keys()])) {
      if (!readable.has(groupId)) evictGroup(groupId);
    }
  }

  function markAllGapped(): void {
    gapEpoch += 1;
    for (const entry of threads.values()) {
      entry.gapped = true;
      entry.dirty = true;
    }
    for (const entry of groups.values()) entry.dirty = true;
  }

  function reset(): void {
    threads.clear();
    threadVersions.clear();
    conversationInvalidations.clear();
    conversationKinds.clear();
    groups.clear();
    groupVersions.clear();
    epoch += 1;
    gapEpoch += 1;
  }

  return {
    getThread,
    saveThread,
    beginThreadFetch,
    isThreadCurrent,
    isThreadSuperseded,
    isThreadInvalidated,
    hasNewerThreadMutations,
    commitThread,
    saveThreadCards,
    appendLiveMessage,
    markThreadDirty,
    evictThread,
    evictThreadsByConversation,
    evictMissingThreads,
    getGroup,
    saveGroup,
    beginGroupFetch,
    isGroupCurrent,
    isGroupSuperseded,
    isGroupInvalidated,
    commitGroup,
    markGroupDirty,
    evictGroup,
    evictMissingGroups,
    markAllGapped,
    reset,
    invalidationVersion: (conversationId, threadId) =>
      threadVersions.get(threadCacheKey(conversationId, threadId))?.invalidationVersion ?? 0,
    fetchSeq: (conversationId, threadId) =>
      threadVersions.get(threadCacheKey(conversationId, threadId))?.fetchSeq ?? 0,
    groupInvalidationVersion: (groupId) => groupVersions.get(groupId)?.invalidationVersion ?? 0,
    groupFetchSeq: (groupId, part = "summaries") => {
      const version = groupVersions.get(groupId);
      if (!version) return 0;
      return part === "summaries" ? version.summariesFetchSeq : version.tasksFetchSeq;
    },
    size: () => threads.size,
    groupSize: () => groups.size,
  };
}
