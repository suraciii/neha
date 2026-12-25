// One ChatView the page renders and the values a Chat that left the
// screen keeps while its cards answer the host's teardown request.

import type {
  Approval,
  Bot,
  Chat,
  ChatStatus,
  Computer,
  FileSummary,
  Group,
  GroupApproval,
  Message,
  QuestionView,
  RunActivity,
  RunProgress,
  RunWait,
  VaultRequest,
} from "@/shared/api";

// What a ChatView renders. Most of it is the page's own state, which moves on
// to the next Chat as soon as the reader switches; a Chat that leaves keeps the
// values it showed, so its view — and the apps' frames inside it — is frozen
// rather than remounted while they answer the host's teardown request.
export interface FrozenChat {
  bot: Bot | null;
  chat: Chat | null;
  group: Group | null;
  groupApprovals: GroupApproval[];
  activities: (RunActivity | null)[];
  groupWaitingOn: string | null | undefined;
  computer: Computer | null;
  messages: Message[];
  detachedMessageIds: string[];
  files: Record<string, FileSummary>;
  approvals: Approval[];
  questions: Record<string, QuestionView>;
  credentials: VaultRequest[];
  submitting: boolean;
  stopping: boolean;
  status: ChatStatus;
  queue: RunProgress | null;
  busy: boolean;
  canStop: boolean;
  activity: RunActivity | null;
  stopped: RunActivity | null;
  deciding: string | null;
  answering: string | null;
  decidingQuestion: string | null;
  waiting: RunWait | null;
  waitingRun: string | null;
  controlRequestPending: boolean;
  error: string | null;
}

// One ChatView the page renders. The entry keeps its identity for as long as its
// view is mounted: a Chat that leaves is the same entry, so <For> freezes its
// view instead of remounting it.
export interface ChatPane {
  id: string;
}

// How long a Chat the reader left may keep its view — and the apps' frames
// inside it — alive while its cards answer the host's teardown request. A
// document that never answers must not hold the view forever.
export const CHAT_HANDOFF_MS = 600;
