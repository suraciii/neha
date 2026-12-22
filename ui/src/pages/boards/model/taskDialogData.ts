import type {
  Approval,
  ApprovalAudienceView,
  GroupApproval,
  OutgoingDraftValues,
} from "@/shared/api";
import { mergeApprovals, mergeGroupApprovals } from "@/shared/lib/chat";
import type { TaskTarget } from "@/shared/lib/domain";

// The Task card's permission table is shared with every Task surface; it lives
// in the domain layer so Boards, All Tasks, and Group TaskCards ask one rule.
export { type TaskPermissions, taskPermissions } from "@/shared/lib/domain";

// One stable identity for an open Task, across the internal reading trail.
export function taskTargetKey(target: TaskTarget): string {
  return [target.kind, target.container, target.task, target.thread].join("\u0000");
}

// Plain reply drafts belong to one account, source, and Thread. A receipt for
// one Task can clear only its own draft and never another Task's.
export function taskDraftKey(account: string, target: TaskTarget): string {
  return `${account}\u0000${taskTargetKey(target)}`;
}

// Keeps the answers this Task card showed while a reread lists only what still
// waits. The Space omits an answered Card from that list and its answer
// carries no lasting field on the list path, so the Card in memory keeps the
// outcome and a Card rebuilt from a read without it falls back to the generic
// answer word.
export function mergeTaskApprovals(
  listed: Array<Approval | ApprovalAudienceView>,
  shown: Array<Approval | ApprovalAudienceView>,
): Array<Approval | ApprovalAudienceView> {
  const merged = new Map<string, Approval | ApprovalAudienceView>();
  for (const card of mergeApprovals(
    listed.filter((card): card is Approval => !("conversation" in card)),
    shown.filter((card): card is Approval => !("conversation" in card)),
  )) {
    merged.set(card.approval, card);
  }
  for (const card of mergeGroupApprovals(
    listed.filter((card): card is GroupApproval => "conversation" in card),
    shown.filter((card): card is GroupApproval => "conversation" in card),
  )) {
    merged.set(card.approval, card);
  }
  return [...merged.values()].sort((left, right) => left.approval.localeCompare(right.approval));
}

// Applies a decision another client reported to the Card this Task still
// shows, keeping a known lasting outcome when the decision names one.
export function withApprovalDecision(
  card: Approval | ApprovalAudienceView,
  decision:
    | { decided: boolean; lasting?: boolean; outgoingDraft?: OutgoingDraftValues }
    | undefined,
): Approval | ApprovalAudienceView {
  if (!decision) return card;
  const outgoingDraft = decision.outgoingDraft;
  if ("conversation" in card) {
    if (
      card.decided === decision.decided &&
      (outgoingDraft === undefined || card.decided_outgoing_draft === outgoingDraft)
    ) {
      return card;
    }
    return {
      ...card,
      decided: decision.decided,
      ...(outgoingDraft === undefined ? {} : { decided_outgoing_draft: outgoingDraft }),
    };
  }
  const lasting = decision.lasting;
  if (
    card.decided === decision.decided &&
    (lasting === undefined || card.decidedLasting === lasting) &&
    (outgoingDraft === undefined || card.decided_outgoing_draft === outgoingDraft)
  ) {
    return card;
  }
  return {
    ...card,
    decided: decision.decided,
    ...(lasting === undefined ? {} : { decidedLasting: lasting }),
    ...(outgoingDraft === undefined ? {} : { decided_outgoing_draft: outgoingDraft }),
  };
}
