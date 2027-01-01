import type {
  Approval,
  ApprovalAudienceView,
  AttentionEntry,
  Group,
  Message,
  RunActivity,
  TaskView,
  ThreadSummary,
} from "@/shared/api";
import { locale, t } from "@/shared/i18n";
import {
  attentionEntryConversation,
  compareWaitingEntries,
  type WaitingKind,
} from "@/shared/lib/domain";
import { localizedFailureCopy } from "@/shared/lib/errors";
import { escapeControls, plainPreview } from "@/shared/lib/format";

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
  // Loaded Thread summaries, including background Runs that can attribute an
  // Approval whose active Run has already left `group.active_runs`.
  summaries?: readonly ThreadSummary[];
}

// Everything the Group stream already knows when it places a waiting card:
// the live Run registry, the Group's active Runs, loaded activities, Board
// Tasks, Thread summaries, and loaded Messages.
export interface ApprovalThreadContext {
  group: Group | null | undefined;
  runThreadOf?: (run: string) => string | undefined;
  activities?: readonly RunActivity[];
  tasks?: readonly TaskView[];
  summaries?: readonly ThreadSummary[];
  messages?: readonly Message[];
}

// The Thread a waiting Approval belongs to, with its display title when one
// can be resolved. A null title keeps the Thread openable with fallback copy.
export interface ApprovalThreadOrigin {
  thread: string;
  title: string | null;
}

function nonEmpty(value: unknown): string | null {
  return typeof value === "string" && value !== "" ? value : null;
}

function runThread(run: string | null, context: ApprovalThreadContext): string | null {
  if (run === null) return null;
  const live = context.runThreadOf?.(run);
  if (typeof live === "string" && live !== "") return live;
  const active = context.group?.active_runs?.find((known) => known.run === run)?.thread_id;
  if (nonEmpty(active)) return nonEmpty(active);
  for (const summary of context.summaries ?? []) {
    if (summary.background?.some((item) => item.run === run)) return summary.thread.id;
  }
  return null;
}

// The one authoritative resolver for the Thread a waiting Approval belongs to:
// the card's explicit Thread, then its Run's Thread from the live registry or
// the Group's active Runs, then the Run whose activity recorded the card's
// action for older audience projections. No match stays null rather than
// guessing a Thread.
export function resolveApprovalThread(
  approval: Approval | ApprovalAudienceView,
  context: ApprovalThreadContext,
): string | null {
  const explicit = nonEmpty("thread" in approval ? approval.thread : null);
  if (explicit) return explicit;
  const run = "run" in approval ? nonEmpty(approval.run) : null;
  const fromRun = runThread(run, context);
  if (fromRun) return fromRun;
  const action = nonEmpty(approval.action);
  if (action === null) return null;
  for (const activity of context.activities ?? []) {
    if (!activity.actions.some((entry) => entry.action === action)) continue;
    const fromActivity = runThread(activity.run, context) ?? nonEmpty(activity.threadId);
    if (fromActivity) return fromActivity;
  }
  return null;
}

function cleanTitle(text: string): string | null {
  const copy = localizedFailureCopy(text, undefined, locale());
  const localized = copy === null ? text : t(copy.key, copy.params);
  const cleaned = plainPreview(localized).trim();
  return cleaned === "" ? null : escapeControls(cleaned);
}

// The Thread's display title, matching GroupThreads: a bound Board Task's
// title first (canceled Tasks are ignored there too), then the Thread
// summary's plain preview, then a loaded root Message's plain preview. A
// Thread with none stays null so the card shows the fallback copy.
export function resolveApprovalThreadTitle(
  thread: string,
  context: Pick<ApprovalThreadContext, "tasks" | "summaries" | "messages">,
): string | null {
  for (const task of context.tasks ?? []) {
    if (task.state === "canceled") continue;
    if (task.thread !== thread && task.root_message !== thread) continue;
    if (typeof task.title !== "string") continue;
    const title = cleanTitle(task.title);
    if (title) return title;
  }
  const summary = context.summaries?.find((known) => known.thread.id === thread);
  if (summary) {
    const preview = cleanTitle(summary.thread.preview);
    if (preview) return preview;
  }
  const root = context.messages?.find((message) => message.id === thread);
  if (root) {
    const preview = cleanTitle(root.text);
    if (preview) return preview;
  }
  return null;
}

export function resolveApprovalThreadSource(
  approval: Approval | ApprovalAudienceView,
  context: ApprovalThreadContext,
): ApprovalThreadOrigin | null {
  const thread = resolveApprovalThread(approval, context);
  if (thread === null) return null;
  return { thread, title: resolveApprovalThreadTitle(thread, context) };
}

// The root Thread a waiting entry belongs to, when it belongs to one.
export function threadForEntry(
  entry: AttentionEntry,
  group: Group,
  messages: readonly Message[],
  summaries?: readonly ThreadSummary[],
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
  for (const summary of summaries ?? []) {
    for (const item of summary.background ?? []) {
      if (!runThreads.has(item.run)) runThreads.set(item.run, summary.thread.id);
    }
  }
  switch (entry.kind) {
    case "question":
      return (
        rootOfMessage.get(entry.question.message) ??
        runThreads.get(entry.question.run) ??
        entry.question.message
      );
    case "approval":
      return resolveApprovalThread(entry.approval, { group, messages, summaries });
    case "credential":
      return entry.request.thread || runThreads.get(entry.request.run) || null;
    case "control_request":
      return runThreads.get(entry.run) ?? null;
  }
}

// Each Group topic whose L1 decision waits on this reader, keyed by root id.
// Questions, Approvals, and credential requests all name a Message, a Thread,
// or a Run; a Run maps through the Group's active run list, then the loaded
// Thread summaries' background Runs.
export function waitingByThread(input: ThreadWaitingInput): Map<string, ThreadWaiting> {
  const map = new Map<string, ThreadWaiting>();
  if (!input.group) return map;
  const entries = input.entries
    .filter((entry) => attentionEntryConversation(entry) === input.group!.id)
    .sort(compareWaitingEntries);
  for (const entry of entries) {
    const thread = threadForEntry(entry, input.group, input.messages, input.summaries);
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
