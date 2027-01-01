// The read-only tail loader for one triage card. It reads recent Messages with
// the same chat_read / conversation_read paths a Chat or Thread uses, seeds
// from the Conversation and Thread caches for an instant first paint, and
// prefetches the next cards without touching read cursors or presence.
import { createEffect, createSignal, untrack } from "solid-js";
import type { ConversationCache, ThreadCache } from "@/pages/chat";
import type { Chat, Commands, FileSummary, Group, Message, MessagePage } from "@/shared/api";
import { unpackMessagePage } from "@/shared/api";
import { messageFiles } from "@/shared/lib/chat";
import { messageFor } from "@/shared/lib/errors";
import { compareSeq } from "@/shared/lib/primitives";
import type { TriageItem } from "./triageQueue";

export const TRIAGE_TAIL_LIMIT = 20;
export const TRIAGE_EARLIER_LIMIT = 50;

export interface TriageSliceRef {
  conversationId: string;
  conversationKind: "chat" | "group" | "board";
  threadId: string | null;
  focusMessageId?: string | null;
}

export interface TriageSliceEntry {
  key: string;
  messages: Message[];
  files: Record<string, FileSummary>;
  hasEarlier: boolean;
  olderCursor: string | null;
  loaded: boolean;
  loading: boolean;
  loadingEarlier: boolean;
  error: string | null;
}

export interface TriageSliceReaderOptions {
  commands: Commands;
  conversationCache?: ConversationCache;
  threadCache?: ThreadCache;
  chats?: () => readonly Chat[];
  groups?: () => readonly Group[];
}

export interface TriageSliceReader {
  ensure(ref: TriageSliceRef, options?: { silent?: boolean; force?: boolean }): void;
  loadEarlier(ref: TriageSliceRef): Promise<boolean>;
  peek(ref: TriageSliceRef): TriageSliceEntry | undefined;
  prefetch(items: readonly TriageItem[]): void;
  dispose(): void;
}

export function triageSliceKey(ref: TriageSliceRef): string {
  return `${ref.conversationKind}:${ref.conversationId}:${ref.threadId ?? ""}:${ref.focusMessageId ?? ""}`;
}

export function triageRefOfItem(item: TriageItem): TriageSliceRef {
  return {
    conversationId: item.conversationId,
    conversationKind: item.conversationKind,
    threadId: item.threadId,
    focusMessageId: item.focusMessageId,
  };
}

function mergeMessages(previous: readonly Message[], latest: readonly Message[]): Message[] {
  if (previous.length === 0) return [...latest];
  if (latest.length === 0) return [...previous];
  const byId = new Map<string, Message>();
  for (const message of previous) byId.set(message.id, message);
  for (const message of latest) byId.set(message.id, message);
  return [...byId.values()].sort(
    (left, right) => compareSeq(left.seq, right.seq) || left.id.localeCompare(right.id),
  );
}

function referencedFileIds(messages: readonly Message[]): string[] {
  const ids = new Set<string>();
  for (const message of messages) {
    for (const id of messageFiles(message)) ids.add(id);
  }
  return [...ids];
}

function emptyEntry(key: string, loading: boolean): TriageSliceEntry {
  return {
    key,
    messages: [],
    files: {},
    hasEarlier: false,
    olderCursor: null,
    loaded: false,
    loading,
    loadingEarlier: false,
    error: null,
  };
}

async function readPage(
  commands: Commands,
  ref: TriageSliceRef,
  options: { beforeSeq?: string | null; limit: number },
): Promise<MessagePage> {
  const before = options.beforeSeq ? { before_seq: options.beforeSeq } : {};
  const raw =
    ref.conversationKind === "chat"
      ? await commands.command("chat_read", {
          chat: ref.conversationId,
          limit: options.limit,
          ...before,
        })
      : ref.threadId !== null && ref.threadId !== ""
        ? await commands.command("conversation_read", {
            conversation: ref.conversationId,
            thread: ref.threadId,
            limit: options.limit,
            ...before,
          })
        : await commands.command("conversation_read", {
            conversation: ref.conversationId,
            ...(ref.conversationKind === "group" ? { roots_only: true } : {}),
            limit: options.limit,
            ...before,
          });
  return unpackMessagePage(raw);
}

async function readFocusMessage(commands: Commands, ref: TriageSliceRef): Promise<Message | null> {
  if (!ref.focusMessageId) return null;
  try {
    const raw =
      ref.conversationKind === "chat"
        ? await commands.command("chat_read", {
            chat: ref.conversationId,
            message: ref.focusMessageId,
          })
        : await commands.command("conversation_read", {
            conversation: ref.conversationId,
            message: ref.focusMessageId,
          });
    const page = unpackMessagePage(raw);
    return page.messages.find((message) => message.id === ref.focusMessageId) ?? null;
  } catch {
    return null;
  }
}

export function createTriageSliceReader(options: TriageSliceReaderOptions): TriageSliceReader {
  const [entries, setEntries] = createSignal<Record<string, TriageSliceEntry>>(
    {},
    { ownedWrite: true },
  );
  const generations = new Map<string, number>();
  const inFlight = new Set<string>();
  let disposed = false;

  function patchEntry(key: string, patch: Partial<TriageSliceEntry>): void {
    if (disposed) return;
    setEntries((current) => {
      const existing = current[key] ?? emptyEntry(key, false);
      return { ...current, [key]: { ...existing, ...patch } };
    });
  }

  function cachedSlice(ref: TriageSliceRef): Partial<TriageSliceEntry> | null {
    if (ref.threadId !== null && ref.threadId !== "") {
      const thread = options.threadCache?.getThread(ref.conversationId, ref.threadId);
      if (thread === undefined) return null;
      const conversation = options.conversationCache?.get(ref.conversationId);
      return {
        messages: thread.messages,
        files: conversation?.files ?? {},
        hasEarlier: thread.hasEarlierMessages,
        olderCursor: thread.olderCursor,
        loaded: true,
      };
    }
    if (ref.conversationKind === "board") return null;
    const snapshot = options.conversationCache?.get(ref.conversationId);
    if (snapshot === undefined) return null;
    const expected = ref.conversationKind === "group" ? "group" : "chat";
    if (snapshot.kind !== expected) return null;
    return {
      messages: snapshot.messages,
      files: snapshot.files,
      hasEarlier: snapshot.hasEarlierMessages,
      olderCursor: snapshot.olderCursor,
      loaded: true,
    };
  }

  async function loadFiles(
    ref: TriageSliceRef,
    messages: readonly Message[],
    known: Record<string, FileSummary>,
  ): Promise<Record<string, FileSummary>> {
    const ids = referencedFileIds(messages);
    if (ids.length === 0) return known;
    if (ids.every((id) => id in known)) return known;
    try {
      const rows = await options.commands.command("file_list", { chat: ref.conversationId });
      const merged = { ...known };
      for (const file of Array.isArray(rows) ? rows : []) merged[file.id] = file;
      return merged;
    } catch {
      return known;
    }
  }

  async function fetchTail(ref: TriageSliceRef, key: string, generation: number) {
    try {
      const page = await readPage(options.commands, ref, {
        limit: TRIAGE_TAIL_LIMIT,
      });
      if (disposed || generations.get(key) !== generation) return;
      let latest: Message[] = [...page.messages];
      let focusDetached = false;
      if (ref.focusMessageId && !latest.some((message) => message.id === ref.focusMessageId)) {
        const focused = await readFocusMessage(options.commands, ref);
        if (disposed || generations.get(key) !== generation) return;
        if (focused !== null) {
          latest = mergeMessages(latest, [focused]);
          focusDetached = true;
        }
      }
      const previous = untrack(entries)[key];
      const messages = mergeMessages(previous?.messages ?? [], latest);
      const files = await loadFiles(ref, messages, previous?.files ?? {});
      if (disposed || generations.get(key) !== generation) return;
      const previousHadEarlier = previous?.hasEarlier === true && previous.olderCursor !== null;
      const hasEarlier = page.has_more || focusDetached || previousHadEarlier;
      const olderCursor = previousHadEarlier
        ? previous.olderCursor
        : hasEarlier
          ? (page.older_cursor ?? page.messages[0]?.seq ?? null)
          : null;
      patchEntry(key, {
        messages,
        files,
        hasEarlier,
        olderCursor,
        loaded: true,
        loading: false,
        error: null,
      });
    } catch (reason) {
      if (disposed || generations.get(key) !== generation) return;
      patchEntry(key, {
        loading: false,
        error: messageFor(reason),
      });
    } finally {
      if (generations.get(key) === generation) inFlight.delete(key);
    }
  }

  function ensure(
    ref: TriageSliceRef,
    ensureOptions: { silent?: boolean; force?: boolean } = {},
  ): void {
    if (disposed) return;
    const key = triageSliceKey(ref);
    const existing = untrack(entries)[key];
    if (inFlight.has(key)) return;
    if (existing?.loading === true) return;
    if (existing?.loaded === true && existing.error === null && ensureOptions.force !== true)
      return;
    if (existing === undefined) {
      const cached = cachedSlice(ref);
      const seed =
        cached === null ? emptyEntry(key, true) : { ...emptyEntry(key, true), ...cached };
      patchEntry(key, seed);
    } else {
      patchEntry(key, { loading: true, loadingEarlier: false, error: null });
    }
    inFlight.add(key);
    const generation = (generations.get(key) ?? 0) + 1;
    generations.set(key, generation);
    void fetchTail(ref, key, generation);
  }

  async function loadEarlier(ref: TriageSliceRef): Promise<boolean> {
    if (disposed) return false;
    const key = triageSliceKey(ref);
    const entry = untrack(entries)[key];
    if (
      entry === undefined ||
      entry.loadingEarlier ||
      !entry.hasEarlier ||
      entry.olderCursor === null
    ) {
      return false;
    }
    const generation = generations.get(key) ?? 0;
    patchEntry(key, { loadingEarlier: true });
    try {
      const page = await readPage(options.commands, ref, {
        beforeSeq: entry.olderCursor,
        limit: TRIAGE_EARLIER_LIMIT,
      });
      if (disposed || generations.get(key) !== generation) return false;
      const current = untrack(entries)[key] ?? entry;
      const messages = mergeMessages(current.messages, page.messages);
      const files = await loadFiles(ref, messages, current.files);
      if (disposed || generations.get(key) !== generation) return false;
      const hasEarlier = page.has_more;
      const olderCursor = page.has_more
        ? (page.older_cursor ?? page.messages[0]?.seq ?? null)
        : null;
      patchEntry(key, {
        messages,
        files,
        hasEarlier,
        olderCursor,
        loadingEarlier: false,
        error: null,
      });
      return page.messages.length > 0;
    } catch (reason) {
      if (disposed || generations.get(key) !== generation) return false;
      patchEntry(key, {
        loadingEarlier: false,
        error: messageFor(reason),
      });
      return false;
    }
  }

  function peek(ref: TriageSliceRef): TriageSliceEntry | undefined {
    return entries()[triageSliceKey(ref)];
  }

  function prefetch(items: readonly TriageItem[]): void {
    for (const item of items) {
      ensure(triageRefOfItem(item), { silent: true });
    }
  }

  function dispose(): void {
    disposed = true;
    for (const key of inFlight) {
      generations.set(key, (generations.get(key) ?? 0) + 1);
    }
    inFlight.clear();
    setEntries({});
  }

  return { ensure, loadEarlier, peek, prefetch, dispose };
}

// The per-card hook: seeds from the shared cache, revalidates in the
// background, and exposes the tail plus an upward earlier-message loader.
export function useTriageSlice(ref: () => TriageSliceRef | null, reader: TriageSliceReader) {
  createEffect(
    () => {
      const current = ref();
      return current === null ? null : triageSliceKey(current);
    },
    () => {
      const current = untrack(ref);
      if (current !== null) reader.ensure(current);
    },
  );
  return {
    slice: () => {
      const current = ref();
      return current === null ? undefined : reader.peek(current);
    },
    loadEarlier: () => {
      const current = ref();
      return current === null ? Promise.resolve(false) : reader.loadEarlier(current);
    },
  };
}
