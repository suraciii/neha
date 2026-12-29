import type { Group, GroupApproval, Message, QuestionView, VaultRequest } from "@/shared/api";
import { compareSeq } from "@/shared/lib/primitives";
import { isRequestClosed } from "./credentials";

/** One Group topic where a decision waits on the signed-in reader. */
export interface ThreadWaiting {
  prompt: string;
  bot: string | null;
}

export interface ThreadWaitingInput {
  group: Group | null | undefined;
  accountId: string;
  messages: readonly Message[];
  questions: Readonly<Record<string, QuestionView>>;
  groupApprovals?: readonly GroupApproval[];
  credentials?: readonly VaultRequest[];
}

// Each Group topic whose decision waits on this reader, keyed by root id.
// Questions, Approvals, and credential requests all name a Message, a Thread,
// or a Run; a Run maps to its Thread only through the Group's active run list.
export function waitingByThread(input: ThreadWaitingInput): Map<string, ThreadWaiting> {
  const map = new Map<string, ThreadWaiting>();
  if (!input.group) return map;
  const rootOfMessage = new Map<string, string>();
  for (const message of input.messages) {
    rootOfMessage.set(
      message.id,
      message.thread_id && message.thread_id !== message.id ? message.thread_id : message.id,
    );
  }
  const runThreads = new Map<string, string>();
  for (const run of input.group.active_runs ?? []) {
    if (run.thread_id) runThreads.set(run.run, run.thread_id);
  }
  const questions = Object.values(input.questions)
    .filter(
      (question) =>
        question.acting === input.accountId &&
        question.decision == null &&
        !question.expired &&
        !question.closed,
    )
    .sort((left, right) => compareSeq(left.seq, right.seq));
  for (const question of questions) {
    const thread = rootOfMessage.get(question.message) ?? runThreads.get(question.run);
    if (!thread || map.has(thread)) continue;
    map.set(thread, { prompt: question.input?.text?.trim() ?? "", bot: question.bot });
  }
  for (const approval of input.groupApprovals ?? []) {
    if (approval.decided === true || approval.decided === false || approval.expired === true) {
      continue;
    }
    const waitingOn =
      "waiting_on" in approval && typeof approval.waiting_on === "string"
        ? approval.waiting_on
        : "acting" in approval && typeof approval.acting === "string"
          ? approval.acting
          : null;
    if (waitingOn !== input.accountId) continue;
    const explicit =
      "thread" in approval && typeof approval.thread === "string" && approval.thread !== ""
        ? approval.thread
        : null;
    const thread = explicit ?? ("run" in approval ? runThreads.get(approval.run) : undefined);
    if (!thread || map.has(thread)) continue;
    const summaryText =
      "summary" in approval && typeof approval.summary === "string" ? approval.summary.trim() : "";
    map.set(thread, { prompt: summaryText, bot: approval.bot });
  }
  for (const request of input.credentials ?? []) {
    if (isRequestClosed(request)) continue;
    const thread = request.thread || runThreads.get(request.run);
    if (!thread || map.has(thread)) continue;
    map.set(thread, {
      prompt: (request.label || request.purpose || "").trim(),
      bot: request.bot,
    });
  }
  return map;
}
