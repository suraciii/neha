import type { AttentionEntry, SummonAttentionItem, TaskRequestAttentionItem } from "@/shared/api";
import { type MessageKey, t } from "@/shared/i18n";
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

// The action words the paper-ink surfaces share: the four soft summon kinds
// plus the confirmation a blocked Task without `ping_user` asks for.
export type SummonKindValue = NonNullable<SummonAttentionItem["kind"]>;

export const SUMMON_KIND_KEYS: Record<SummonKindValue, MessageKey> = {
  decision: "attention.summon.decision",
  advice: "attention.summon.advice",
  material: "attention.summon.material",
  review: "attention.summon.review",
};

export function summonKindKey(kind: SummonAttentionItem["kind"] | undefined): MessageKey {
  return kind == null ? "attention.summon.confirm" : SUMMON_KIND_KEYS[kind];
}

export function summonKindLabel(kind: SummonAttentionItem["kind"] | undefined): string {
  return t(summonKindKey(kind));
}

export function summonActionLabel(kind: SummonAttentionItem["kind"] | undefined): string {
  return t("attention.summon.label", { kind: summonKindLabel(kind) });
}

export function waitingKindActionKey(kind: WaitingKind): MessageKey {
  switch (kind) {
    case "approval":
      return "attention.waiting.approval";
    case "question":
      return "group.waiting.question";
    case "credential":
      return "group.waiting.credential";
    case "control_request":
      return "group.waiting.controlRequest";
  }
}

export function waitingKindActionLabel(kind: WaitingKind): string {
  return t(waitingKindActionKey(kind));
}

// What one Group or Board row says when anything waits for the signed-in
// User there: one action short word for a single item, or the item count.
// Muted rows keep the same words and drop only their color.
export type ConversationWaitingAction =
  "many" | "summon" | "blocked_task" | "failed_task" | WaitingKind;

export interface ConversationWaitingSummary {
  count: number;
  tone: "warn" | "bad";
  action: ConversationWaitingAction;
  summonKind?: SummonAttentionItem["kind"];
  targetEntry?: AttentionEntry;
}

export function conversationWaitingForMe(
  conversationId: string | null | undefined,
  entries: readonly AttentionEntry[],
  summons: readonly SummonAttentionItem[] = [],
  taskRequests: readonly TaskRequestAttentionItem[] = [],
): ConversationWaitingSummary | null {
  if (!conversationId) return null;
  const ownEntries = entries.filter(
    (entry) => attentionEntryConversation(entry) === conversationId,
  );
  const ownSummons = summons.filter((item) => item.conversation === conversationId);
  const ownTasks = taskRequests.filter((item) => item.board === conversationId);
  const count = ownEntries.length + ownSummons.length + ownTasks.length;
  if (count === 0) return null;
  if (count > 1) {
    return {
      count,
      tone: "warn",
      action: "many",
      targetEntry: ownEntries[0],
    };
  }
  const task = ownTasks[0];
  if (task !== undefined) {
    return task.kind === "failed"
      ? { count, tone: "bad", action: "failed_task" }
      : { count, tone: "warn", action: "blocked_task" };
  }
  const summon = ownSummons[0];
  if (summon !== undefined) {
    return {
      count,
      tone: "warn",
      action: "summon",
      summonKind: summon.kind,
    };
  }
  const entry = ownEntries[0]!;
  return {
    count,
    tone: "warn",
    action: entry.kind,
    targetEntry: entry,
  };
}

export function waitingSummaryLabel(summary: ConversationWaitingSummary): string {
  switch (summary.action) {
    case "many":
      return t("group.waiting.many", { count: summary.count });
    case "summon":
      return summonActionLabel(summary.summonKind);
    case "blocked_task":
      return t("attention.summon.label", { kind: t("attention.summon.confirm") });
    case "failed_task":
      return t("attention.outcome.failed");
    default:
      return waitingKindActionLabel(summary.action);
  }
}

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
