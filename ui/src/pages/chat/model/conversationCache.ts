// The bounded, in-memory snapshots of the Conversations the reader visited.
// Switching back to a cached Conversation hydrates its last authoritative read
// before a silent revalidation refreshes it. Snapshots hold only plain JSON
// state: no Blob, Object URL, DOM node, or persisted browser storage.
import type {
  Approval,
  Bot,
  Chat,
  Computer,
  FileSummary,
  Group,
  Message,
  RunActivity,
  VaultRequest,
} from "@/shared/api";

export const MAX_CACHED_CONVERSATIONS = 20;
export const MAX_CACHED_MESSAGES = 100;
export const MAX_CACHED_FILES = 300;

export interface ConversationCacheLimits {
  maxConversations: number;
  maxMessages: number;
  maxFiles: number;
}

export interface ConversationSnapshot {
  id: string;
  kind: "chat" | "group";
  conversation: Chat | Group;
  /** Latest non-optimistic, non-detached Messages, bounded by maxMessages. */
  messages: Message[];
  hasEarlierMessages: boolean;
  olderCursor: string | null;
  /** Plain FileSummary metadata, bounded by maxFiles. */
  files: Record<string, FileSummary>;
  approvals: Approval[];
  credentials: VaultRequest[];
  bot: Bot | null;
  computer: Computer | null;
  computerGeneration: number;
  activity: RunActivity | null;
  stoppedActivity: RunActivity | null;
  revalidatedAt: number;
  dirty: boolean;
  /** A gap may exist until a full read covers it, so live appends stop. */
  gapped: boolean;
  fetchSeq: number;
}

export interface ConversationSnapshotDraft {
  kind: "chat" | "group";
  conversation: Chat | Group;
  messages: readonly Message[];
  hasEarlierMessages: boolean;
  olderCursor: string | null;
  files: Readonly<Record<string, FileSummary>>;
  approvals: readonly Approval[];
  credentials: readonly VaultRequest[];
  bot: Bot | null;
  computer: Computer | null;
  computerGeneration: number;
  activity: RunActivity | null;
  stoppedActivity: RunActivity | null;
  /** Deep-linked Messages prepended ahead of the loaded page; never cached. */
  detachedMessageIds?: readonly string[];
  dirty?: boolean;
  gapped?: boolean;
}

export interface ConversationCacheToken {
  id: string;
  epoch: number;
  invalidationVersion: number;
  fetchSeq: number;
  mutationVersion: number;
  gapEpoch: number;
}

export interface ConversationCache {
  get(id: string): ConversationSnapshot | undefined;
  save(id: string, draft: ConversationSnapshotDraft): ConversationSnapshot;
  /** Reserves the next fetch sequence for one Conversation. */
  beginFetch(id: string, kind?: "chat" | "group"): ConversationCacheToken;
  /** Whether the token is still the newest fetch and was not evicted. */
  isCurrent(token: ConversationCacheToken): boolean;
  /** Whether a newer fetch for the same Conversation superseded the token. */
  isSuperseded(token: ConversationCacheToken): boolean;
  /** Whether the Conversation was evicted or the cache epoch advanced. */
  isInvalidated(token: ConversationCacheToken): boolean;
  /** Whether a live mutation or a record gap landed after the token was issued. */
  hasNewerMutations(token: ConversationCacheToken): boolean;
  commit(id: string, token: ConversationCacheToken, draft: ConversationSnapshotDraft): boolean;
  appendLiveMessage(id: string, message: Message): boolean;
  patchApproval(id: string, approval: string, patch: Partial<Approval>): boolean;
  /** Applies a terminal patch to every cached Conversation holding this Approval. */
  patchApprovalAcross(approval: string, patch: Partial<Approval>): boolean;
  patchCredential(id: string, request: string, patch: Partial<VaultRequest>): boolean;
  deleteFile(id: string, fileId: string): boolean;
  clearFinishedActivity(id: string, run: string): boolean;
  markDirty(id: string): void;
  markDirtyByBot(bot: string, options?: { clearComputer?: boolean }): void;
  markAllGapped(): void;
  evict(id: string): void;
  evictByBot(bot: string, extraIds?: Iterable<string>): void;
  /** Evicts cached Conversations and in-flight fetches of `kind` absent from the readable list. */
  evictMissing(kind: "chat" | "group", readableIds: Iterable<string>): void;
  reset(): void;
  invalidationVersion(id: string): number;
  fetchSeq(id: string): number;
  size(): number;
}

interface VersionState {
  invalidationVersion: number;
  fetchSeq: number;
  mutationVersion: number;
  kind?: "chat" | "group";
}

function clampLimit(value: number, fallback: number): number {
  if (!Number.isFinite(value) || value < 0) return fallback;
  return Math.floor(value);
}

function pruneFiles(
  files: Readonly<Record<string, FileSummary>>,
  messages: readonly Message[],
  maxFiles: number,
): Record<string, FileSummary> {
  const entries = Object.entries(files);
  if (entries.length <= maxFiles) return { ...files };
  if (maxFiles === 0) return {};
  const referenced = new Set<string>();
  for (const message of messages) {
    if (message.file) referenced.add(message.file);
    for (const id of message.files ?? []) referenced.add(id);
  }
  const kept: Record<string, FileSummary> = {};
  let count = 0;
  for (const [id, file] of entries) {
    if (!referenced.has(id)) continue;
    kept[id] = file;
    count += 1;
    if (count >= maxFiles) return kept;
  }
  for (const [id, file] of entries) {
    if (id in kept) continue;
    kept[id] = file;
    count += 1;
    if (count >= maxFiles) break;
  }
  return kept;
}

function cloneSnapshot(entry: ConversationSnapshot): ConversationSnapshot {
  return {
    ...entry,
    messages: [...entry.messages],
    files: { ...entry.files },
    approvals: [...entry.approvals],
    credentials: [...entry.credentials],
  };
}

export function createConversationCache(
  limits: Partial<ConversationCacheLimits> = {},
): ConversationCache {
  const maxConversations = clampLimit(
    limits.maxConversations ?? MAX_CACHED_CONVERSATIONS,
    MAX_CACHED_CONVERSATIONS,
  );
  const maxMessages = clampLimit(limits.maxMessages ?? MAX_CACHED_MESSAGES, MAX_CACHED_MESSAGES);
  const maxFiles = clampLimit(limits.maxFiles ?? MAX_CACHED_FILES, MAX_CACHED_FILES);
  const entries = new Map<string, ConversationSnapshot>();
  const versions = new Map<string, VersionState>();
  let epoch = 0;
  let gapEpoch = 0;

  function versionState(id: string): VersionState {
    let version = versions.get(id);
    if (!version) {
      version = { invalidationVersion: 0, fetchSeq: 0, mutationVersion: 0 };
      versions.set(id, version);
    }
    return version;
  }

  function bumpMutation(id: string): void {
    versionState(id).mutationVersion += 1;
  }

  function buildEntry(
    id: string,
    draft: ConversationSnapshotDraft,
    options: { dirty: boolean; gapped: boolean; fetchSeq: number },
  ): ConversationSnapshot {
    const detached = draft.detachedMessageIds ?? [];
    const detachedSet = new Set(detached);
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
      id,
      kind: draft.kind,
      conversation: draft.conversation,
      messages,
      hasEarlierMessages,
      olderCursor,
      files: pruneFiles(draft.files, messages, maxFiles),
      approvals: [...draft.approvals],
      credentials: [...draft.credentials],
      bot: draft.bot,
      computer: draft.computer,
      computerGeneration: draft.computerGeneration,
      activity: draft.activity,
      stoppedActivity: draft.stoppedActivity,
      revalidatedAt: Date.now(),
      dirty: options.dirty,
      gapped: options.gapped,
      fetchSeq: options.fetchSeq,
    };
  }

  function evict(id: string): void {
    entries.delete(id);
    const version = versionState(id);
    version.invalidationVersion += 1;
  }

  function enforceConversationLimit(): void {
    while (entries.size > maxConversations) {
      const oldest = entries.keys().next().value as string | undefined;
      if (oldest === undefined) break;
      evict(oldest);
    }
  }

  function get(id: string): ConversationSnapshot | undefined {
    const entry = entries.get(id);
    if (!entry) return undefined;
    entries.delete(id);
    entries.set(id, entry);
    return cloneSnapshot(entry);
  }

  function save(id: string, draft: ConversationSnapshotDraft): ConversationSnapshot {
    const existing = entries.get(id);
    const version = versionState(id);
    version.kind = draft.kind;
    version.mutationVersion += 1;
    const entry = buildEntry(id, draft, {
      dirty: draft.dirty ?? false,
      gapped: draft.gapped ?? existing?.gapped ?? false,
      fetchSeq: version.fetchSeq,
    });
    entries.delete(id);
    entries.set(id, entry);
    enforceConversationLimit();
    return cloneSnapshot(entry);
  }

  function beginFetch(id: string, kind?: "chat" | "group"): ConversationCacheToken {
    const version = versionState(id);
    if (kind !== undefined) version.kind = kind;
    version.fetchSeq += 1;
    return {
      id,
      epoch,
      invalidationVersion: version.invalidationVersion,
      fetchSeq: version.fetchSeq,
      mutationVersion: version.mutationVersion,
      gapEpoch,
    };
  }

  function isCurrent(token: ConversationCacheToken): boolean {
    if (token.epoch !== epoch) return false;
    const version = versions.get(token.id);
    if (!version) return false;
    return (
      version.invalidationVersion === token.invalidationVersion &&
      version.fetchSeq === token.fetchSeq
    );
  }

  function isInvalidated(token: ConversationCacheToken): boolean {
    if (token.epoch !== epoch) return true;
    const version = versions.get(token.id);
    if (!version) return true;
    return version.invalidationVersion !== token.invalidationVersion;
  }

  function isSuperseded(token: ConversationCacheToken): boolean {
    if (token.epoch !== epoch) return false;
    const version = versions.get(token.id);
    if (!version) return false;
    return (
      version.invalidationVersion === token.invalidationVersion &&
      version.fetchSeq !== token.fetchSeq
    );
  }

  function hasNewerMutations(token: ConversationCacheToken): boolean {
    if (token.epoch !== epoch) return true;
    if (token.gapEpoch !== gapEpoch) return true;
    const version = versions.get(token.id);
    return version === undefined || version.mutationVersion !== token.mutationVersion;
  }

  function commit(
    id: string,
    token: ConversationCacheToken,
    draft: ConversationSnapshotDraft,
  ): boolean {
    if (token.id !== id || !isCurrent(token)) return false;
    const version = versionState(id);
    version.kind = draft.kind;
    const gappedDuringFetch = token.gapEpoch !== gapEpoch;
    const mutatedDuringFetch = version.mutationVersion !== token.mutationVersion;
    const entry = buildEntry(id, draft, {
      dirty: gappedDuringFetch || mutatedDuringFetch,
      gapped: gappedDuringFetch,
      fetchSeq: token.fetchSeq,
    });
    entries.delete(id);
    entries.set(id, entry);
    enforceConversationLimit();
    return true;
  }

  function markDirty(id: string): void {
    bumpMutation(id);
    const entry = entries.get(id);
    if (entry) entry.dirty = true;
  }

  function markDirtyByBot(bot: string, options?: { clearComputer?: boolean }): void {
    for (const entry of entries.values()) {
      if (entry.kind !== "chat") continue;
      const conversation = entry.conversation as Chat;
      if (conversation.bot !== bot && entry.bot?.id !== bot) continue;
      bumpMutation(entry.id);
      entry.dirty = true;
      if (options?.clearComputer === true) entry.computer = null;
    }
  }

  function appendLiveMessage(id: string, message: Message): boolean {
    bumpMutation(id);
    const entry = entries.get(id);
    if (!entry) return false;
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

  function patchApproval(id: string, approval: string, patch: Partial<Approval>): boolean {
    bumpMutation(id);
    const entry = entries.get(id);
    if (!entry) return false;
    entry.dirty = true;
    let found = false;
    entry.approvals = entry.approvals.map((card) => {
      if (card.approval !== approval) return card;
      found = true;
      return { ...card, ...patch };
    });
    return found;
  }

  function patchApprovalAcross(approval: string, patch: Partial<Approval>): boolean {
    let matched = false;
    for (const entry of entries.values()) {
      let found = false;
      entry.approvals = entry.approvals.map((card) => {
        if (card.approval !== approval) return card;
        found = true;
        return { ...card, ...patch };
      });
      if (!found) continue;
      matched = true;
      bumpMutation(entry.id);
      entry.dirty = true;
    }
    return matched;
  }

  function patchCredential(id: string, request: string, patch: Partial<VaultRequest>): boolean {
    bumpMutation(id);
    const entry = entries.get(id);
    if (!entry) return false;
    entry.dirty = true;
    let found = false;
    entry.credentials = entry.credentials.map((card) => {
      if (card.request !== request) return card;
      found = true;
      return { ...card, ...patch };
    });
    return found;
  }

  function deleteFile(id: string, fileId: string): boolean {
    bumpMutation(id);
    const entry = entries.get(id);
    if (!entry) return false;
    entry.dirty = true;
    if (!(fileId in entry.files)) return false;
    const files = { ...entry.files };
    delete files[fileId];
    entry.files = files;
    return true;
  }

  function clearFinishedActivity(id: string, run: string): boolean {
    bumpMutation(id);
    const entry = entries.get(id);
    if (!entry) return false;
    entry.dirty = true;
    if (entry.activity?.run !== run) return false;
    entry.activity = null;
    return true;
  }

  function markAllGapped(): void {
    gapEpoch += 1;
    for (const entry of entries.values()) {
      entry.gapped = true;
      entry.dirty = true;
    }
  }

  function evictByBot(bot: string, extraIds: Iterable<string> = []): void {
    const ids = new Set<string>(extraIds);
    for (const entry of entries.values()) {
      if (entry.kind !== "chat") continue;
      const conversation = entry.conversation as Chat;
      if (conversation.bot === bot || entry.bot?.id === bot) ids.add(entry.id);
    }
    for (const id of ids) evict(id);
  }

  function evictMissing(kind: "chat" | "group", readableIds: Iterable<string>): void {
    const readable = new Set(readableIds);
    const ids = new Set<string>();
    for (const [id, entry] of entries) {
      if (entry.kind === kind && !readable.has(id)) ids.add(id);
    }
    for (const [id, version] of versions) {
      if (version.kind === kind && !readable.has(id)) ids.add(id);
    }
    for (const id of ids) evict(id);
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
    hasNewerMutations,
    commit,
    appendLiveMessage,
    patchApproval,
    patchApprovalAcross,
    patchCredential,
    deleteFile,
    clearFinishedActivity,
    markDirty,
    markDirtyByBot,
    markAllGapped,
    evict,
    evictByBot,
    evictMissing,
    reset,
    invalidationVersion: (id) => versions.get(id)?.invalidationVersion ?? 0,
    fetchSeq: (id) => versions.get(id)?.fetchSeq ?? 0,
    size: () => entries.size,
  };
}
