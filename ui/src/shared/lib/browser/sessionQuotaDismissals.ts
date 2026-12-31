// Quota banner dismissals last for this browser session, isolated by account,
// conversation context, and banner reason. A different reason (for example low
// balance becoming exhausted) is a new key and may speak again. Signing out
// clears every remembered dismissal.

import { createSignal } from "solid-js";

const STORAGE_KEY = "neha.chat.quotaDismissed.v1";

let memoryKeys = new Set<string>();
const [revision, setRevision] = createSignal(0);

function storage(): Storage | null {
  if (typeof window === "undefined") return null;
  try {
    return window.sessionStorage ?? null;
  } catch {
    return null;
  }
}

function keyFor(accountId: string, context: string, bannerKey: string): string {
  return `${accountId}:${context}:${bannerKey}`;
}

function readKeys(): Set<string> {
  const store = storage();
  if (store === null) return new Set(memoryKeys);
  let raw: string | null;
  try {
    raw = store.getItem(STORAGE_KEY);
  } catch {
    return new Set(memoryKeys);
  }
  if (raw === null) return new Set();
  try {
    const parsed: unknown = JSON.parse(raw);
    if (!Array.isArray(parsed)) return new Set();
    const keys = new Set(parsed.filter((value): value is string => typeof value === "string"));
    memoryKeys = new Set(keys);
    return keys;
  } catch {
    return new Set();
  }
}

function writeKeys(keys: Set<string>): void {
  memoryKeys = new Set(keys);
  const store = storage();
  if (store === null) return;
  try {
    if (keys.size === 0) store.removeItem(STORAGE_KEY);
    else store.setItem(STORAGE_KEY, JSON.stringify([...keys]));
  } catch {
    // Storage refused the write: the memory copy still serves this tab.
  }
}

export function isQuotaBannerDismissed(
  accountId: string | null | undefined,
  context: string | null | undefined,
  bannerKey: string,
): boolean {
  revision();
  if (!accountId || !context || !bannerKey) return false;
  return readKeys().has(keyFor(accountId, context, bannerKey));
}

export function dismissQuotaBanner(
  accountId: string | null | undefined,
  context: string | null | undefined,
  bannerKey: string,
): void {
  if (!accountId || !context || !bannerKey) return;
  const keys = readKeys();
  keys.add(keyFor(accountId, context, bannerKey));
  writeKeys(keys);
  setRevision((value) => value + 1);
}

export function clearQuotaDismissals(): void {
  memoryKeys = new Set();
  setRevision((value) => value + 1);
  const store = storage();
  if (store === null) return;
  try {
    store.removeItem(STORAGE_KEY);
  } catch {
    // Nothing to clear when sessionStorage is unavailable.
  }
}
