// A Chat's credential request cards: their order, the ones a read keeps,
// and the event that asks.

import type { RecordEvent, VaultRequest } from "@/shared/api";

// Whether the User answered this credential request.
export function isRequestAnswered(request: VaultRequest): boolean {
  return request.saved === true || request.declined === true;
}

export function isRequestClosed(request: VaultRequest): boolean {
  return isRequestAnswered(request) || request.expired === true;
}

// Credential requests arrive in order of their identifiers, which carry the
// time.
export function byRequest(left: VaultRequest, right: VaultRequest): number {
  return left.request.localeCompare(right.request);
}

// The Cards one Chat's read keeps: what the Space lists, and the ones this page
// already holds. A read sent before an answer describes the record as it was
// then, so a verdict the page watched land wins over the listed Card. A Card the
// read answers the same way it was already known keeps its object, so the view
// keeps its element: a re-read must not refocus the User away from the Card a
// notification brought them to.
export function mergeCredentials(listed: VaultRequest[], shown: VaultRequest[]): VaultRequest[] {
  const merged = new Map<string, VaultRequest>();
  for (const request of shown) merged.set(request.request, request);
  for (const request of listed) {
    const current = merged.get(request.request);
    if (!current) {
      merged.set(request.request, request);
      continue;
    }
    // The answer this page watched is newer than the read's.
    if (isRequestClosed(current) && !isRequestClosed(request)) continue;
    // The Card answers the same way: keep the object the element is keyed by.
    if (
      current.saved === request.saved &&
      current.declined === request.declined &&
      (current.expired === true) === (request.expired === true)
    )
      continue;
    merged.set(request.request, request);
  }
  return [...merged.values()].sort(byRequest);
}

// The credential request a `neha.vault.requested` event carries, when it is
// whole. The kind is passed through: only the Space decides which kind it asks
// for, and a kind the record does not hold is no request at all.
export function vaultRequested(event: RecordEvent): VaultRequest | null {
  const data = event.data;
  const text = (key: string): string | null => {
    const value = data[key];
    return typeof value === "string" ? value : null;
  };
  const request = text("request");
  const run = text("run");
  const chat = text("chat");
  const bot = text("bot");
  const name = text("name");
  const label = text("label");
  const purpose = text("purpose");
  const kind = data.kind;
  if (!request || !run || !chat || !bot || !name || !label || !purpose) return null;
  if (
    kind !== "key" &&
    kind !== "login" &&
    kind !== "card" &&
    kind !== "contact" &&
    kind !== "secret"
  )
    return null;
  const card: VaultRequest = {
    request,
    run,
    chat,
    bot,
    kind,
    name,
    label,
    purpose,
    saved: false,
    declined: false,
  };
  // A null here is the Space saying that no entry is replaced, which is not the
  // same as saying nothing.
  if ("replace" in data) card.replace = text("replace");
  if ("expires_at" in data) card.expires_at = text("expires_at");
  card.expired = data.expired === true;
  return card;
}
