// The slice of the Chat runtime's Thread cache a Board Task Thread reads.
// Boards keeps its own structural port so the pages layer never cross-imports
// another page; the runtime's Thread cache satisfies it directly.
import type { Approval, ApprovalAudienceView, Message, QuestionView, RunWait } from "@/shared/api";

export interface TaskThreadSnapshot {
  conversationId: string;
  threadId: string;
  messages: Message[];
  hasEarlierMessages: boolean;
  olderCursor: string | null;
  approvals: Array<Approval | ApprovalAudienceView>;
  questions: QuestionView[];
  wait: RunWait | null;
  runBot: string | null;
  revalidatedAt: number;
  dirty: boolean;
  gapped: boolean;
  fetchSeq: number;
}

export interface TaskThreadSnapshotDraft {
  kind?: "chat" | "group" | "board";
  messages: readonly Message[];
  hasEarlierMessages: boolean;
  olderCursor: string | null;
  approvals?: readonly (Approval | ApprovalAudienceView)[];
  questions?: readonly QuestionView[];
  wait?: RunWait | null;
  runBot?: string | null;
  detachedMessageIds?: readonly string[];
  dirty?: boolean;
  gapped?: boolean;
}

export interface TaskThreadToken {
  conversationId: string;
  threadId: string;
  epoch: number;
  invalidationVersion: number;
  conversationInvalidationVersion: number;
  fetchSeq: number;
  mutationVersion: number;
  gapEpoch: number;
}

export interface TaskThreadCards {
  approvals: Array<Approval | ApprovalAudienceView>;
  questions: QuestionView[];
  wait: RunWait | null;
  runBot: string | null;
}

export interface TaskThreadCache {
  getThread(conversationId: string, threadId: string): TaskThreadSnapshot | undefined;
  beginThreadFetch(
    conversationId: string,
    threadId: string,
    kind?: "chat" | "group" | "board",
  ): TaskThreadToken;
  isThreadInvalidated(token: TaskThreadToken): boolean;
  commitThread(
    conversationId: string,
    threadId: string,
    token: TaskThreadToken,
    draft: TaskThreadSnapshotDraft,
  ): boolean;
  saveThreadCards(conversationId: string, threadId: string, cards: TaskThreadCards): boolean;
  markThreadDirty(conversationId: string, threadId: string): void;
  evictThread(conversationId: string, threadId: string): void;
}
