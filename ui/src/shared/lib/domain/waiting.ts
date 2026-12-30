import type { AttentionEntry } from "@/shared/api";
import { attentionId } from "./boardRequests";

// The L1 waiting requests one User sees, ordered by the product's one
// attention priority: a Question first, then an Approval, a credential
// request, and a screen-control request; within a kind, the earliest request
// wins (UUID v7 identifiers are time ordered).
export type WaitingKind = AttentionEntry["kind"];

export const WAITING_ORDER: readonly WaitingKind[] = [
  "question",
  "approval",
  "credential",
  "control_request",
];

export const WAITING_KIND_KEYS = {
  question: "group.waiting.question",
  approval: "group.waiting.approval",
  credential: "group.waiting.credential",
  control_request: "group.waiting.controlRequest",
} as const;

export interface GroupWaiting {
  count: number;
  primaryKind: WaitingKind;
  targetEntry: AttentionEntry;
  entries: AttentionEntry[];
}

export function waitingPriority(kind: WaitingKind): number {
  return WAITING_ORDER.indexOf(kind);
}

export function compareWaitingEntries(left: AttentionEntry, right: AttentionEntry): number {
  const priority = waitingPriority(left.kind) - waitingPriority(right.kind);
  if (priority !== 0) return priority;
  return attentionId(left).localeCompare(attentionId(right));
}

export function attentionEntryConversation(entry: AttentionEntry): string | null {
  return entry.conversationId ?? entry.conversation?.id ?? null;
}

// Everything that directly waits for the signed-in User in one Group. L2 and
// L3 entries never reach the attention list, so this is the one Group-row and
// Group-header projection.
export function groupWaitingForMe(
  groupId: string | null | undefined,
  entries: readonly AttentionEntry[],
): GroupWaiting | null {
  if (!groupId) return null;
  const own = entries.filter((entry) => attentionEntryConversation(entry) === groupId);
  if (own.length === 0) return null;
  const sorted = [...own].sort(compareWaitingEntries);
  const first = sorted[0];
  if (!first) return null;
  return {
    count: sorted.length,
    primaryKind: first.kind,
    targetEntry: first,
    entries: sorted,
  };
}
