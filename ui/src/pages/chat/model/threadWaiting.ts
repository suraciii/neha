import type { AttentionEntry, Group, Message } from "@/shared/api";
import {
  attentionEntryConversation,
  compareWaitingEntries,
  type WaitingKind,
} from "@/shared/lib/domain";

/** One Group topic where a decision directly waits on the signed-in reader. */
export interface ThreadWaiting {
  prompt: string;
  bot: string | null;
  kind: WaitingKind;
}

export interface ThreadWaitingInput {
  group: Group | null | undefined;
  messages: readonly Message[];
  // The authoritative L1 entries; L2/L3 cards never mark a Thread waiting.
  entries: readonly AttentionEntry[];
}

// The root Thread a waiting entry belongs to, when it belongs to one.
export function threadForEntry(
  entry: AttentionEntry,
  group: Group,
  messages: readonly Message[],
): string | null {
  const rootOfMessage = new Map<string, string>();
  for (const message of messages) {
    rootOfMessage.set(
      message.id,
      message.thread_id && message.thread_id !== message.id ? message.thread_id : message.id,
    );
  }
  const runThreads = new Map<string, string>();
  for (const run of group.active_runs ?? []) {
    if (run.thread_id) runThreads.set(run.run, run.thread_id);
  }
  switch (entry.kind) {
    case "question":
      return (
        rootOfMessage.get(entry.question.message) ??
        runThreads.get(entry.question.run) ??
        entry.question.message
      );
    case "approval": {
      const approval = entry.approval;
      const explicit =
        "thread" in approval && typeof approval.thread === "string" && approval.thread !== ""
          ? approval.thread
          : null;
      if (explicit) return explicit;
      return "run" in approval && typeof approval.run === "string"
        ? (runThreads.get(approval.run) ?? null)
        : null;
    }
    case "credential":
      return entry.request.thread || runThreads.get(entry.request.run) || null;
    case "control_request":
      return runThreads.get(entry.run) ?? null;
  }
}

// Each Group topic whose L1 decision waits on this reader, keyed by root id.
// Questions, Approvals, and credential requests all name a Message, a Thread,
// or a Run; a Run maps to its Thread only through the Group's active run list.
export function waitingByThread(input: ThreadWaitingInput): Map<string, ThreadWaiting> {
  const map = new Map<string, ThreadWaiting>();
  if (!input.group) return map;
  const entries = input.entries
    .filter((entry) => attentionEntryConversation(entry) === input.group!.id)
    .sort(compareWaitingEntries);
  for (const entry of entries) {
    const thread = threadForEntry(entry, input.group, input.messages);
    let prompt = "";
    switch (entry.kind) {
      case "question": {
        const question = entry.question;
        prompt = (question.input?.text ?? "").trim();
        break;
      }
      case "approval": {
        const approval = entry.approval;
        prompt =
          "summary" in approval && typeof approval.summary === "string"
            ? approval.summary.trim()
            : "";
        break;
      }
      case "credential": {
        const request = entry.request;
        prompt = (request.label || request.purpose || "").trim();
        break;
      }
      case "control_request": {
        prompt = (entry.wait.text ?? "").trim();
        break;
      }
    }
    if (!thread || map.has(thread)) continue;
    map.set(thread, { prompt, bot: entry.bot, kind: entry.kind });
  }
  return map;
}
