import type {
  Account,
  Approval,
  ApprovalAudienceView,
  BoardView,
  Group,
  GroupApproval,
  OutgoingDraftValues,
  TaskView,
} from "@/shared/api";
import { mergeApprovals, mergeGroupApprovals } from "@/shared/lib/chat";
import type { TaskSourceKind, TaskTarget } from "@/shared/lib/domain";
import {
  canManageBoard,
  canManageBoardTask,
  canManageGroup,
  canManageTask,
  canPostBoard,
  canPostGroup,
  isSoloOwnerBoard,
  isSoloOwnerGroup,
} from "@/shared/lib/domain";

// One stable identity for an open Task, across the internal reading trail.
export function taskTargetKey(target: TaskTarget): string {
  return [target.kind, target.container, target.task, target.thread].join("\u0000");
}

// Plain reply drafts belong to one account, source, and Thread. A receipt for
// one Task can clear only its own draft and never another Task's.
export function taskDraftKey(account: string, target: TaskTarget): string {
  return `${account}\u0000${taskTargetKey(target)}`;
}

export interface TaskPermissions {
  archived: boolean;
  soloOwner: boolean;
  canPost: boolean;
  canManage: boolean;
  canManageTask: boolean;
  canStop: boolean;
  canCancel: boolean;
  canReopen: boolean;
}

// The Task card's one permission table. A standalone Board runs through its
// Grants; a Group Task uses Group authority. Every mutation also requires an
// unarchived container; reopening additionally requires the Task owner and
// posting authority, matching the record's checks.
export function taskPermissions(input: {
  kind: TaskSourceKind;
  board?: BoardView | null;
  group?: Group | null;
  task: TaskView;
  account: Account;
  // The owner of the Bot working the Task now, when known.
  botOwner?: string | null;
}): TaskPermissions {
  const { task, account, botOwner } = input;
  const activeRun =
    task.active_run !== null && (task.state === "claimed" || task.state === "blocked");
  const runOwner = task.owner === account.id || (botOwner != null && botOwner === account.id);
  const reopenableState = task.state === "completed" || task.state === "failed";

  if (input.kind === "board") {
    const board = input.board ?? null;
    const archived = board?.archived === true;
    const grantPost = board !== null && canPostBoard(board, account);
    const manage = board !== null && canManageBoard(board, account);
    return {
      archived,
      soloOwner: board !== null && isSoloOwnerBoard(board, account.id),
      canPost: grantPost && !archived,
      canManage: manage,
      canManageTask: !archived && canManageBoardTask(board, account, task),
      canStop: !archived && activeRun && (runOwner || manage),
      canCancel:
        !archived &&
        canManageBoardTask(board, account, task) &&
        task.state !== "completed" &&
        task.state !== "canceled",
      canReopen: !archived && grantPost && task.owner === account.id && reopenableState,
    };
  }

  const group = input.group ?? null;
  const post = group !== null && canPostGroup(group, account);
  const manage = group !== null && canManageGroup(group, account);
  return {
    archived: false,
    soloOwner: group !== null && isSoloOwnerGroup(group, account.id),
    canPost: post,
    canManage: manage,
    canManageTask: group !== null && canManageTask(group, account, task),
    canStop: activeRun && (runOwner || manage),
    canCancel:
      group !== null &&
      canManageTask(group, account, task) &&
      task.state !== "completed" &&
      task.state !== "failed" &&
      task.state !== "canceled",
    canReopen: post && task.owner === account.id && reopenableState,
  };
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
