// The bounded, in-memory snapshots of the Boards the reader visited. Switching
// back hydrates the Board header, Tasks, and decoration before a silent
// revalidation refreshes them. Snapshots hold only plain JSON metadata: no
// Blob, Object URL, DOM node, or persisted browser storage.
import type { BoardView, FileSummary, TaskView, ThreadSummary } from "@/shared/api";

export const MAX_CACHED_BOARDS = 12;

export interface BoardDetailCacheLimits {
  maxBoards: number;
}

export interface ThreadHint {
  file?: string;
  page?: boolean;
}

export interface BoardDetailSnapshot {
  boardId: string;
  board: BoardView;
  tasks: TaskView[];
  titles: Record<string, string>;
  files: Record<string, FileSummary>;
  threadHints: Record<string, ThreadHint>;
  replyCounts: Record<string, number>;
  threadSummaries?: Record<string, ThreadSummary>;
  revalidatedAt: number;
  dirty: boolean;
  fetchSeq: number;
}

export interface BoardDetailSnapshotDraft {
  board: BoardView;
  tasks: readonly TaskView[];
  titles: Readonly<Record<string, string>>;
  files: Readonly<Record<string, FileSummary>>;
  threadHints: Readonly<Record<string, ThreadHint>>;
  replyCounts: Readonly<Record<string, number>>;
  threadSummaries?: Readonly<Record<string, ThreadSummary>>;
  dirty?: boolean;
}

export interface BoardDetailCacheToken {
  boardId: string;
  epoch: number;
  invalidationVersion: number;
  fetchSeq: number;
  mutationVersion: number;
  gapEpoch: number;
}

export interface BoardDetailCache {
  get(boardId: string): BoardDetailSnapshot | undefined;
  save(boardId: string, draft: BoardDetailSnapshotDraft): BoardDetailSnapshot;
  beginFetch(boardId: string): BoardDetailCacheToken;
  isCurrent(token: BoardDetailCacheToken): boolean;
  isSuperseded(token: BoardDetailCacheToken): boolean;
  isInvalidated(token: BoardDetailCacheToken): boolean;
  commit(boardId: string, token: BoardDetailCacheToken, draft: BoardDetailSnapshotDraft): boolean;
  markDirty(boardId: string): void;
  markAllGapped(): void;
  evict(boardId: string): void;
  /** Evicts cached Boards absent from the readable list after a successful list read. */
  evictMissing(readableBoardIds: Iterable<string>): void;
  reset(): void;
  invalidationVersion(boardId: string): number;
  fetchSeq(boardId: string): number;
  size(): number;
}

interface VersionState {
  invalidationVersion: number;
  fetchSeq: number;
  mutationVersion: number;
}

function clampLimit(value: number, fallback: number): number {
  if (!Number.isFinite(value) || value < 0) return fallback;
  return Math.floor(value);
}

function cloneSnapshot(entry: BoardDetailSnapshot): BoardDetailSnapshot {
  return {
    ...entry,
    tasks: [...entry.tasks],
    titles: { ...entry.titles },
    files: { ...entry.files },
    threadHints: { ...entry.threadHints },
    replyCounts: { ...entry.replyCounts },
    ...(entry.threadSummaries ? { threadSummaries: { ...entry.threadSummaries } } : {}),
  };
}

export function createBoardDetailCache(
  limits: Partial<BoardDetailCacheLimits> = {},
): BoardDetailCache {
  const maxBoards = clampLimit(limits.maxBoards ?? MAX_CACHED_BOARDS, MAX_CACHED_BOARDS);
  const entries = new Map<string, BoardDetailSnapshot>();
  const versions = new Map<string, VersionState>();
  let epoch = 0;
  let gapEpoch = 0;

  function versionState(boardId: string): VersionState {
    let version = versions.get(boardId);
    if (!version) {
      version = { invalidationVersion: 0, fetchSeq: 0, mutationVersion: 0 };
      versions.set(boardId, version);
    }
    return version;
  }

  function buildEntry(
    boardId: string,
    draft: BoardDetailSnapshotDraft,
    options: { dirty: boolean; fetchSeq: number },
  ): BoardDetailSnapshot {
    return {
      boardId,
      board: draft.board,
      tasks: [...draft.tasks],
      titles: { ...draft.titles },
      files: { ...draft.files },
      threadHints: { ...draft.threadHints },
      replyCounts: { ...draft.replyCounts },
      ...(draft.threadSummaries ? { threadSummaries: { ...draft.threadSummaries } } : {}),
      revalidatedAt: Date.now(),
      dirty: options.dirty,
      fetchSeq: options.fetchSeq,
    };
  }

  function evict(boardId: string): void {
    entries.delete(boardId);
    versionState(boardId).invalidationVersion += 1;
  }

  function enforceLimit(): void {
    while (entries.size > maxBoards) {
      const oldest = entries.keys().next().value as string | undefined;
      if (oldest === undefined) break;
      evict(oldest);
    }
  }

  function get(boardId: string): BoardDetailSnapshot | undefined {
    const entry = entries.get(boardId);
    if (!entry) return undefined;
    entries.delete(boardId);
    entries.set(boardId, entry);
    return cloneSnapshot(entry);
  }

  function save(boardId: string, draft: BoardDetailSnapshotDraft): BoardDetailSnapshot {
    const version = versionState(boardId);
    version.mutationVersion += 1;
    const entry = buildEntry(boardId, draft, {
      dirty: draft.dirty ?? false,
      fetchSeq: version.fetchSeq,
    });
    entries.delete(boardId);
    entries.set(boardId, entry);
    enforceLimit();
    return cloneSnapshot(entry);
  }

  function beginFetch(boardId: string): BoardDetailCacheToken {
    const version = versionState(boardId);
    version.fetchSeq += 1;
    return {
      boardId,
      epoch,
      invalidationVersion: version.invalidationVersion,
      fetchSeq: version.fetchSeq,
      mutationVersion: version.mutationVersion,
      gapEpoch,
    };
  }

  function isInvalidated(token: BoardDetailCacheToken): boolean {
    if (token.epoch !== epoch) return true;
    const version = versions.get(token.boardId);
    if (!version) return true;
    return version.invalidationVersion !== token.invalidationVersion;
  }

  function isCurrent(token: BoardDetailCacheToken): boolean {
    if (token.epoch !== epoch) return false;
    if (isInvalidated(token)) return false;
    const version = versions.get(token.boardId);
    return version !== undefined && version.fetchSeq === token.fetchSeq;
  }

  function isSuperseded(token: BoardDetailCacheToken): boolean {
    if (token.epoch !== epoch) return false;
    if (isInvalidated(token)) return false;
    const version = versions.get(token.boardId);
    return version !== undefined && version.fetchSeq !== token.fetchSeq;
  }

  function commit(
    boardId: string,
    token: BoardDetailCacheToken,
    draft: BoardDetailSnapshotDraft,
  ): boolean {
    if (token.boardId !== boardId || !isCurrent(token)) return false;
    const version = versionState(boardId);
    const gappedDuringFetch = token.gapEpoch !== gapEpoch;
    const mutatedDuringFetch = version.mutationVersion !== token.mutationVersion;
    const entry = buildEntry(boardId, draft, {
      dirty: gappedDuringFetch || mutatedDuringFetch || (draft.dirty ?? false),
      fetchSeq: token.fetchSeq,
    });
    entries.delete(boardId);
    entries.set(boardId, entry);
    enforceLimit();
    return true;
  }

  function markDirty(boardId: string): void {
    const entry = entries.get(boardId);
    const version = versions.get(boardId);
    if (!entry && !version) return;
    versionState(boardId).mutationVersion += 1;
    if (entry) entry.dirty = true;
  }

  function markAllGapped(): void {
    gapEpoch += 1;
    for (const entry of entries.values()) entry.dirty = true;
  }

  function evictMissing(readableBoardIds: Iterable<string>): void {
    const readable = new Set(readableBoardIds);
    for (const boardId of new Set<string>([...entries.keys(), ...versions.keys()])) {
      if (!readable.has(boardId)) evict(boardId);
    }
  }

  function reset(): void {
    entries.clear();
    versions.clear();
    epoch += 1;
    gapEpoch += 1;
  }

  return {
    get,
    save,
    beginFetch,
    isCurrent,
    isSuperseded,
    isInvalidated,
    commit,
    markDirty,
    markAllGapped,
    evict,
    evictMissing,
    reset,
    invalidationVersion: (boardId) => versions.get(boardId)?.invalidationVersion ?? 0,
    fetchSeq: (boardId) => versions.get(boardId)?.fetchSeq ?? 0,
    size: () => entries.size,
  };
}
