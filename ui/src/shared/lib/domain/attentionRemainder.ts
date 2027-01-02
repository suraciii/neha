// The effective remainder after local answers: one reconciliation for the
// inbox badge, the digest card, the return bar, and the triage deck.
//
// A local success is recorded with the projection generation, the request's
// identity, and the member keys the projection held when the command left.
// When the receipt arrives after a newer projection, it deducts from the
// newer explicit total only if that total still names the same valid request;
// a dropped request or a new round of the same Task never double-deducts.
import type {
  AttentionEntry,
  AttentionItem,
  SummonAttentionItem,
  TaskRequestAttentionItem,
} from "@/shared/api";
import { attentionId } from "./boardRequests";

export interface AttentionLocalHandled {
  generation: number;
  identity: string;
  members: string[];
}

export interface AttentionIdentityInput {
  entries: readonly AttentionEntry[];
  summons?: readonly SummonAttentionItem[];
  taskRequests?: readonly TaskRequestAttentionItem[];
  attentionItems?: readonly AttentionItem[];
}

export interface AttentionHandledScope {
  generation: number;
  identities: ReadonlyMap<string, string>;
  mutedKeys?: ReadonlySet<string>;
  trustedKeys?: ReadonlySet<string>;
  // Keys the current explicit projection already excluded (muted when the
  // projection was taken) and keys whose inclusion in that total is not
  // proven (unconfirmed table or a projection taken while the table was
  // unknown). An excluded key never deducts; an uncertain key deducts only
  // within the same projection generation, never across a receipt.
  excludedKeys?: ReadonlySet<string>;
  uncertainKeys?: ReadonlySet<string>;
}

function rawIdentity(key: string, raw: AttentionItem): string {
  return `${key}|${raw.kind}|${raw.created_at}|${raw.expires_at ?? ""}|${raw.run}|${raw.conversation}`;
}

function entryIdentity(entry: AttentionEntry): string {
  const key = attentionId(entry);
  switch (entry.kind) {
    case "question":
      return `${key}|q|${entry.question.question}|${entry.question.seq ?? ""}|${entry.question.run ?? ""}|${entry.question.chat}`;
    case "approval": {
      const approval = entry.approval;
      const seq = "seq" in approval && typeof approval.seq === "string" ? approval.seq : "";
      return `${key}|a|${approval.approval}|${seq}`;
    }
    case "credential":
      return `${key}|c|${entry.request.request}|${entry.request.seq ?? ""}|${entry.request.run ?? ""}|${entry.request.chat}`;
    case "control_request":
      return `${key}|w|${entry.wait.request ?? entry.run}|${entry.run}`;
  }
}

// One identity per current waiting member. The identity changes when a Task
// re-enters a new blocked/failed round, while an ordinary generation bump for
// the same request keeps it stable.
export function attentionMemberIdentities(input: AttentionIdentityInput): Map<string, string> {
  const rawItems = new Map((input.attentionItems ?? []).map((item) => [item.id, item]));
  const identities = new Map<string, string>();
  for (const entry of input.entries) {
    const key = attentionId(entry);
    if (identities.has(key)) continue;
    const raw = rawItems.get(key);
    identities.set(key, raw ? rawIdentity(key, raw) : entryIdentity(entry));
  }
  for (const summon of input.summons ?? []) {
    const key = `summon:${summon.summon}`;
    if (identities.has(key)) continue;
    const raw = rawItems.get(key);
    identities.set(
      key,
      raw
        ? rawIdentity(key, raw)
        : `${key}|s|${summon.summon}|${summon.seq}|${summon.created_at}|${summon.run}`,
    );
  }
  for (const request of input.taskRequests ?? []) {
    const key = `task:${request.task}`;
    if (identities.has(key)) continue;
    const raw = rawItems.get(key);
    identities.set(
      key,
      raw
        ? rawIdentity(key, raw)
        : `${key}|t|${request.task}|${request.seq}|${request.created_at}|${request.kind}|${request.state}`,
    );
  }
  // A calibration has the raw attention list without hydrated entries; keep
  // every raw item identity so its local successes can be reconciled.
  for (const raw of input.attentionItems ?? []) {
    if (identities.has(raw.id)) continue;
    identities.set(raw.id, rawIdentity(raw.id, raw));
  }
  return identities;
}

export interface AttentionHandledReconciliation {
  // Subtract from an explicit authoritative total.
  active: number;
  // Subtract from the trusted local fallback for an older Space.
  trusted: number;
  // Keys still represented by the current projection whose preview must skip
  // because the reader answered them locally.
  handledKeys: ReadonlySet<string>;
}

// One identity-based reconciliation for counts and previews. A recorded local
// success still belongs to the current projection only when its identity
// matches; a projection that already excluded the key never deducts again,
// and an unproven cross-generation receipt waits for confirmation instead of
// guessing from a raw row that still lists a muted request.
export function reconcileLocalHandled(
  handled: Readonly<Record<string, AttentionLocalHandled>> | undefined,
  scope: AttentionHandledScope,
): AttentionHandledReconciliation {
  let active = 0;
  let trusted = 0;
  const handledKeys = new Set<string>();
  for (const [key, entry] of Object.entries(handled ?? {})) {
    if (scope.mutedKeys?.has(key) === true) continue;
    const current = scope.identities.get(key);
    const sameGeneration = entry.generation === scope.generation;
    if (current !== undefined) {
      if (current !== entry.identity) continue;
      handledKeys.add(key);
      const trustedHere = scope.trustedKeys?.has(key) === true;
      if (scope.excludedKeys?.has(key) === true) {
        // The Space already excluded this request from the explicit total;
        // only the older Space's local trusted floor still counts it.
        if (trustedHere) trusted += 1;
        continue;
      }
      const uncertain = scope.uncertainKeys?.has(key) === true;
      if (!uncertain || sameGeneration) active += 1;
      if (trustedHere) trusted += 1;
    } else if (!sameGeneration || !entry.members.includes(key)) {
    } else {
      handledKeys.add(key);
      if (scope.excludedKeys?.has(key) !== true) active += 1;
    }
  }
  return { active, trusted, handledKeys };
}

// How many recorded local successes still belong to the current projection.
export function localHandledCounts(
  handled: Readonly<Record<string, AttentionLocalHandled>> | undefined,
  scope: AttentionHandledScope,
): { active: number; trusted: number } {
  const { active, trusted } = reconcileLocalHandled(handled, scope);
  return { active, trusted };
}

// Moves still-contained local successes onto the new projection generation
// and drops the ones whose request left or started a new round.
export function migrateLocalHandled(
  handled: Readonly<Record<string, AttentionLocalHandled>> | undefined,
  nextGeneration: number,
  identities: ReadonlyMap<string, string>,
): Record<string, AttentionLocalHandled> {
  const members = [...identities.keys()];
  const next: Record<string, AttentionLocalHandled> = {};
  for (const [key, entry] of Object.entries(handled ?? {})) {
    const current = identities.get(key);
    if (current === undefined || current !== entry.identity) continue;
    next[key] = { generation: nextGeneration, identity: current, members };
  }
  return next;
}
