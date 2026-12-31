// Unsent plain-text drafts survive a phone browser's tab reload in
// sessionStorage. Entries are isolated by account and conversation, bounded per
// entry and in total, and never hold attachments, quotes, credentials, or
// message history. When sessionStorage is unavailable the drafts stay in
// memory for this tab.

export const MAX_STORED_DRAFT_BYTES = 16 * 1024;
export const MAX_STORED_DRAFTS = 20;
const STORAGE_KEY = "neha.chat.drafts.v1";

export type StoredDraftKind = "draft" | "thread";

interface StoredDraftEntry {
  account: string;
  kind: StoredDraftKind;
  conversation: string;
  text: string;
}

let memoryEntries: StoredDraftEntry[] = [];

function storage(): Storage | null {
  if (typeof window === "undefined") return null;
  try {
    return window.sessionStorage ?? null;
  } catch {
    return null;
  }
}

function byteLength(text: string): number {
  if (typeof TextEncoder === "undefined") return text.length;
  return new TextEncoder().encode(text).length;
}

function validEntry(value: unknown): value is StoredDraftEntry {
  if (typeof value !== "object" || value === null) return false;
  const entry = value as Record<string, unknown>;
  return (
    typeof entry.account === "string" &&
    entry.account !== "" &&
    (entry.kind === "draft" || entry.kind === "thread") &&
    typeof entry.conversation === "string" &&
    entry.conversation !== "" &&
    typeof entry.text === "string" &&
    entry.text.trim() !== "" &&
    byteLength(entry.text) <= MAX_STORED_DRAFT_BYTES
  );
}

function readEntries(): StoredDraftEntry[] {
  const store = storage();
  if (store === null) return memoryEntries.map((entry) => ({ ...entry }));
  let raw: string | null;
  try {
    raw = store.getItem(STORAGE_KEY);
  } catch {
    return memoryEntries.map((entry) => ({ ...entry }));
  }
  if (raw === null) return [];
  try {
    const parsed: unknown = JSON.parse(raw);
    if (!Array.isArray(parsed)) return [];
    const entries = parsed.filter(validEntry).slice(-MAX_STORED_DRAFTS);
    memoryEntries = entries.map((entry) => ({ ...entry }));
    return entries;
  } catch {
    return [];
  }
}

function writeEntries(entries: StoredDraftEntry[]): void {
  const bounded = entries.slice(-MAX_STORED_DRAFTS);
  memoryEntries = bounded.map((entry) => ({ ...entry }));
  const store = storage();
  if (store === null) return;
  try {
    if (bounded.length === 0) store.removeItem(STORAGE_KEY);
    else store.setItem(STORAGE_KEY, JSON.stringify(bounded));
  } catch {
    // Storage refused the write: the memory copy still serves this tab.
  }
}

export function persistDraft(
  accountId: string | null | undefined,
  kind: StoredDraftKind,
  conversation: string,
  text: string,
): void {
  if (!accountId || !conversation) return;
  const entries = readEntries();
  const index = entries.findIndex(
    (entry) =>
      entry.account === accountId && entry.kind === kind && entry.conversation === conversation,
  );
  if (index !== -1) entries.splice(index, 1);
  if (text.trim() !== "" && byteLength(text) <= MAX_STORED_DRAFT_BYTES) {
    entries.push({ account: accountId, kind, conversation, text });
  }
  writeEntries(entries);
}

export function loadStoredDrafts(accountId: string | null | undefined): {
  drafts: Record<string, string>;
  threadDrafts: Record<string, string>;
} {
  const drafts: Record<string, string> = {};
  const threadDrafts: Record<string, string> = {};
  if (!accountId) return { drafts, threadDrafts };
  for (const entry of readEntries()) {
    if (entry.account !== accountId) continue;
    if (entry.kind === "thread") threadDrafts[entry.conversation] = entry.text;
    else drafts[entry.conversation] = entry.text;
  }
  return { drafts, threadDrafts };
}

export function clearStoredDrafts(): void {
  memoryEntries = [];
  const store = storage();
  if (store === null) return;
  try {
    store.removeItem(STORAGE_KEY);
  } catch {
    // Nothing to clear when sessionStorage is unavailable.
  }
}
