import type { Account, AttentionEntry, BoardView as Board, Message, TaskView } from "@/shared/api";
import { canPostBoard } from "./boards";

// The identifier of one waiting request. It is the same identity the attention
// list orders by, and it keeps an answered request from matching a new one.
export function attentionId(entry: AttentionEntry): string {
  if (entry.kind === "approval") return entry.approval.approval;
  if (entry.kind === "question") return entry.question.question;
  if (entry.kind === "credential") return entry.request.request;
  return entry.wait.request ?? entry.run;
}

// A Board is not resolved into a Chat or Group, so an Attention entry names it
// by conversation id. A Board the caller cannot read, write, or use stays out.
export function boardRequestBoard(entry: AttentionEntry): string | null {
  if (entry.conversationId) return entry.conversationId;
  if (entry.kind === "question") return entry.question.chat;
  if (entry.kind === "approval") {
    return "conversation" in entry.approval ? entry.approval.conversation : entry.approval.chat;
  }
  if (entry.kind === "credential") return entry.request.chat;
  return entry.conversation?.id ?? null;
}

export function canUseBoardRequests(board: Board | null | undefined, account: Account): boolean {
  return (
    board !== null &&
    board !== undefined &&
    board.standalone !== false &&
    board.archived !== true &&
    canPostBoard(board, account)
  );
}

export function boardRequestsFor(
  entries: readonly AttentionEntry[],
  board: Board | null | undefined,
  account: Account,
): AttentionEntry[] {
  if (board === null || board === undefined || !canUseBoardRequests(board, account)) return [];
  return entries.filter((entry) => boardRequestBoard(entry) === board.board);
}

export function boardRequestsByBoard(
  entries: readonly AttentionEntry[],
  boards: readonly Board[],
  account: Account,
): Map<string, AttentionEntry[]> {
  const grouped = new Map<string, AttentionEntry[]>();
  for (const board of boards) {
    if (!canUseBoardRequests(board, account)) continue;
    const matching = entries.filter((entry) => boardRequestBoard(entry) === board.board);
    if (matching.length > 0) grouped.set(board.board, matching);
  }
  return grouped;
}

// The line a reader can safely scan before opening the Thread. These are the
// same request fields the existing attention UI uses, never an internal id.
export function boardRequestSummary(entry: AttentionEntry): string {
  if (entry.kind === "question") return entry.question.input.text;
  return entry.detail;
}

export type TaskRequestKind = "question" | "approval" | "credential" | "takeover";

// One answerable request as a Task card reads it: its own identity, the kind
// that decides 等你回应 versus 等你审批, and the safe summary line.
export interface TaskRequestItem {
  id: string;
  kind: TaskRequestKind;
  summary: string;
}

// Locate the Task whose Thread holds a request only from an explicit relation
// inside the request's own Group or Board: a Thread it names, or the one
// active Run it names. A caller may pass the messages it read on demand; a
// list view passes none and never reads every Thread to fill a card. A
// missing or ambiguous relation returns null rather than guessing.
export function locateRequestTask(
  entry: AttentionEntry,
  tasks: readonly TaskView[],
  messages: readonly Message[] = [],
): TaskView | null {
  const container = boardRequestBoard(entry);
  if (container === null) return null;
  const byThread = (thread: string | null | undefined): TaskView | null => {
    if (thread === null || thread === undefined || thread === "") return null;
    const found = tasks.find(
      (task) =>
        task.group === container && (task.thread === thread || task.root_message === thread),
    );
    return found ?? null;
  };
  const byRun = (run: string | null | undefined): TaskView | null => {
    if (run === null || run === undefined || run === "") return null;
    const matching = tasks.filter((task) => task.group === container && task.active_run === run);
    return matching.length === 1 ? (matching[0] ?? null) : null;
  };

  if (entry.kind === "approval") {
    const thread = entry.approval.thread;
    const run = "run" in entry.approval ? entry.approval.run : null;
    return byThread(thread) ?? byRun(run);
  }
  if (entry.kind === "question") {
    const direct = byThread(entry.question.message);
    if (direct) return direct;
    const message = messages.find(
      (known) => known.id === entry.question.message && known.chat === container,
    );
    return byThread(message?.thread_id ?? message?.id) ?? byRun(entry.question.run);
  }
  if (entry.kind === "credential") return byRun(entry.request.run);
  return byRun(entry.run);
}

// Locate a Board's request Task from its own Board and an explicit relation.
export function locateBoardRequestTask(
  entry: AttentionEntry,
  boardId: string,
  tasks: readonly TaskView[],
  messages: readonly Message[] = [],
): TaskView | null {
  if (boardRequestBoard(entry) !== boardId) return null;
  return locateRequestTask(entry, tasks, messages);
}

// Project the reader's answerable requests onto the Tasks they name. One
// request identity appears once, and a Task may hold several requests: the
// lane still counts the Task once while its card carries every item.
export function taskRequestEntries(
  entries: readonly AttentionEntry[],
  tasks: readonly TaskView[],
  messages: readonly Message[] = [],
): Record<string, TaskRequestItem[]> {
  const grouped: Record<string, TaskRequestItem[]> = {};
  const seen = new Set<string>();
  for (const entry of entries) {
    const id = attentionId(entry);
    if (seen.has(id)) continue;
    seen.add(id);
    const task = locateRequestTask(entry, tasks, messages);
    if (task === null) continue;
    let items = grouped[task.task];
    if (items === undefined) {
      items = [];
      grouped[task.task] = items;
    }
    items.push({ id, kind: entry.kind, summary: boardRequestSummary(entry) });
  }
  return grouped;
}
