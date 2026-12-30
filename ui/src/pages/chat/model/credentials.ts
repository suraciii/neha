// A Chat's credential request cards: their order, the ones a read keeps,
// and the event that asks.

import type { RecordEvent, VaultRequest } from "@/shared/api";
import { vaultRequestSchema } from "@/shared/lib/vault";

// Whether the User answered this credential request, by filling it or by
// granting a saved entry.
export function isRequestAnswered(request: VaultRequest): boolean {
  return request.saved === true || request.declined === true || request.granted_entry != null;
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
    const next =
      request.thread == null && current.thread != null
        ? { ...request, thread: current.thread }
        : request;
    // The Card answers the same way: keep the object the element is keyed by,
    // unless the read now supplies a schema the shown Card lacked.
    if (
      current.saved === next.saved &&
      current.declined === next.declined &&
      (current.expired === true) === (next.expired === true) &&
      (current.granted_entry ?? null) === (next.granted_entry ?? null) &&
      (current.thread ?? null) === (next.thread ?? null) &&
      (current.schema != null || next.schema == null)
    )
      continue;
    merged.set(request.request, next);
  }
  return [...merged.values()].sort(byRequest);
}

// The credential request a `neha.vault.requested` event carries, when it is
// whole. The kind is passed through: only the Space decides which kind it asks
// for, and a kind the record does not hold is no request at all.
export function vaultRequested(event: RecordEvent): VaultRequest | null {
  if (event.kind !== "neha.vault.requested") return null;
  const data = event.data;
  const card: VaultRequest = {
    request: data.request,
    run: data.run,
    chat: data.chat,
    bot: data.bot,
    kind: data.kind,
    name: data.name,
    label: data.label,
    purpose: data.purpose,
    saved: false,
    declined: false,
    seq: event.seq,
  };
  // A null here is the Space saying that no entry is replaced, which is not the
  // same as saying nothing.
  if ("replace" in data) card.replace = data.replace;
  if ("expires_at" in data) card.expires_at = data.expires_at;
  // The structured model a newer Space writes beside the legacy fields.
  if (data.template != null) card.template = data.template;
  const schema = vaultRequestSchema({ template: data.template, schema: data.schema });
  if (schema != null) card.schema = schema;
  if (data.defaults != null) card.defaults = data.defaults;
  if (data.ephemeral_only === true) card.ephemeral_only = true;
  return card;
}
