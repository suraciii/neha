import type {
  Account,
  AttentionConversationKind,
  AttentionEntry,
  BoardTaskOutcome,
  BoardView,
  Group,
  NotificationScope,
  SummonAttentionItem,
  TaskRequestAttentionItem,
} from "@/shared/api";
import { compareSeq } from "@/shared/lib/primitives";
import { canPostBoard, canReadBoard } from "./boards";
import { canPostGroup } from "./groupAuthority";

// The one projection three surfaces read: the roster entry, the waiting sheet,
// and the Primary Bot's digest card. Each surface renders its own shape, but a
// Task outcome belongs to exactly one action group here, so the three never
// disagree about how many requests wait, how many failures can be retried, or
// how many Tasks finished.
export interface AttentionGroupsInput {
  // The authoritative, audience-filtered waiting requests, in their order.
  entries: readonly AttentionEntry[];
  // Soft summons that wait for the signed-in User, in their order.
  summons?: readonly SummonAttentionItem[];
  // Blocked or failed Task requests that wait for the signed-in User.
  taskRequests?: readonly TaskRequestAttentionItem[];
  // The recent unread terminal Task outcomes the Space named for this User.
  outcomes: readonly BoardTaskOutcome[];
  // Active and archived Boards the reader can see, so archiving or a lost
  // Grant changes retryability without a browser reload.
  boards: readonly BoardView[];
  // The Groups the reader can see.
  groups: readonly Group[];
  // The signed-in User whose authority is checked against the containers.
  account: Account;
}

export interface AttentionGroupCounts {
  readonly waiting: number;
  readonly retryable: number;
  readonly progress: number;
  readonly done: number;
}

// The group one digest entry asks the waiting sheet to bring forward for this
// opening only. The sheet clears the target when that opening ends.
export type AttentionSheetTarget = "waiting" | "retryable" | "progress" | "computers";

// The notification-mute decision shared by the triage queue and the digest
// previews. The authoritative container kind chooses its own scope; a scope
// the page cannot confirm never borrows another container's mute key.
export interface AttentionMuteScope {
  conversationId: string | null;
  conversationKind: AttentionConversationKind | null;
  botId: string | null;
}

// Three states, not a default-false boolean: before the session has a mute
// table (or when its read failed), a scope is unconfirmed rather than unmuted.
// Callers keep authoritative counts but omit previews/content they cannot
// prove unmuted, and a confirmed mute always wins over an unknown sibling.
export type AttentionMuteState = "muted" | "unmuted" | "unknown";
export type AttentionMuteLookup = (scope: NotificationScope) => AttentionMuteState;
// A confirmed mute fact and the revision it landed at. The revision lets a
// surface tell a mute that postdates its last authoritative projection apart
// from one the Space had already excluded when that projection was taken.
export interface AttentionMuteFact {
  state: AttentionMuteState;
  revision: number | null;
}
export type AttentionMuteFactLookup = (scope: NotificationScope) => AttentionMuteFact;

// The local lists that can confirm a container's kind when an older Space
// omitted raw attention item metadata. Both the digest selectors and the
// triage queue read the same resolver so a scope never differs between them.
export interface AttentionScopeLists {
  groups?: readonly { id: string }[];
  chats?: readonly { id: string }[];
  boards?: readonly { board: string }[];
}

export interface AttentionScopeSource {
  raw?: {
    conversation?: string | null;
    conversation_kind?: AttentionConversationKind | null;
    bot?: string | null;
  } | null;
  conversationId?: string | null;
  conversationKind?: AttentionConversationKind | null;
  botId?: string | null;
}

function nonEmpty(value: string | null | undefined): string | null {
  return typeof value === "string" && value !== "" ? value : null;
}

function confirmedContainerKind(
  conversationId: string | null,
  lists: AttentionScopeLists,
): AttentionConversationKind | null {
  if (conversationId === null) return null;
  if ((lists.groups ?? []).some((group) => group.id === conversationId)) return "group";
  if ((lists.chats ?? []).some((chat) => chat.id === conversationId)) return "chat";
  if ((lists.boards ?? []).some((board) => board.board === conversationId)) return "board";
  return null;
}

export function attentionEntryConversationId(entry: AttentionEntry): string | null {
  const direct = nonEmpty(entry.conversationId) ?? nonEmpty(entry.conversation?.id);
  if (direct !== null) return direct;
  if (entry.kind === "approval") {
    return nonEmpty(
      "conversation" in entry.approval ? entry.approval.conversation : entry.approval.chat,
    );
  }
  if (entry.kind === "question") return nonEmpty(entry.question.chat);
  if (entry.kind === "credential") return nonEmpty(entry.request.chat);
  return null;
}

export function attentionEntryBotId(entry: AttentionEntry): string | null {
  const direct = nonEmpty(entry.bot);
  if (direct !== null) return direct;
  if (entry.kind === "approval") return nonEmpty(entry.approval.bot);
  if (entry.kind === "question") return nonEmpty(entry.question.bot);
  if (entry.kind === "credential") return nonEmpty(entry.request.bot);
  return null;
}

// The full scope resolution shared by the digest previews and the triage
// queue: the raw attention_list item is the authority for its container id,
// kind, and Bot; the local entry fields come next; the local lists confirm a
// container kind only when neither names one.
export function resolveAttentionScope(
  source: AttentionScopeSource,
  lists: AttentionScopeLists = {},
): AttentionMuteScope {
  const raw = source.raw ?? undefined;
  const conversationId = nonEmpty(raw?.conversation) ?? nonEmpty(source.conversationId) ?? null;
  const botId = nonEmpty(raw?.bot) ?? nonEmpty(source.botId) ?? null;
  const conversationKind =
    raw?.conversation_kind ??
    source.conversationKind ??
    confirmedContainerKind(conversationId, lists);
  return { conversationId, conversationKind, botId };
}

export function attentionScopeMuteState(
  lookup: AttentionMuteLookup | undefined,
  scope: AttentionMuteScope,
  current?: (scope: NotificationScope) => boolean,
): AttentionMuteState {
  if (lookup === undefined) return "unmuted";
  // An old-generation conservative mute hides content until the new
  // generation confirms it, but it is not a current fact: callers that must
  // decide counts or completion treat it as unknown rather than muted.
  const resolve = (candidate: NotificationScope): AttentionMuteState => {
    const state = lookup(candidate);
    if (state === "muted" && current !== undefined && !current(candidate)) return "unknown";
    return state;
  };
  const space = resolve({ kind: "space" });
  if (space === "muted") return "muted";
  let unknown = space === "unknown";
  if (scope.conversationId !== null) {
    const kind = scope.conversationKind ?? null;
    if (kind === "group" || kind === "board") {
      const container =
        kind === "group"
          ? resolve({ kind: "group", group: scope.conversationId })
          : resolve({ kind: "board", board: scope.conversationId });
      if (container === "muted") return "muted";
      if (container === "unknown") unknown = true;
    } else if (kind === null) {
      // The container kind is not confirmed: a Group or Board mute may still
      // apply, so the scope stays unconfirmed instead of guessing "chat".
      unknown = true;
    }
  }
  if (scope.botId !== null) {
    const bot = resolve({ kind: "bot", bot: scope.botId });
    if (bot === "muted") return "muted";
    if (bot === "unknown") unknown = true;
  }
  return unknown ? "unknown" : "unmuted";
}

// The same four-level resolution over confirmed record facts: the state plus
// the newest mute revision that caused it, so a stale authoritative count can
// be corrected only for facts that truly postdate it.
export function attentionScopeMuteFact(
  lookup: AttentionMuteFactLookup,
  scope: AttentionMuteScope,
): AttentionMuteFact {
  let unknown = false;
  let latest: number | null = null;
  const consider = (candidate: NotificationScope): AttentionMuteState => {
    const fact = lookup(candidate);
    if (fact.state === "muted") {
      if (fact.revision !== null && (latest === null || fact.revision > latest)) {
        latest = fact.revision;
      }
      return "muted";
    }
    if (fact.state === "unknown") unknown = true;
    return fact.state;
  };
  const space = consider({ kind: "space" });
  if (space === "muted") return { state: "muted", revision: latest };
  if (scope.conversationId !== null) {
    const kind = scope.conversationKind ?? null;
    if (kind === "group" || kind === "board") {
      const container = consider(
        kind === "group"
          ? { kind: "group", group: scope.conversationId }
          : { kind: "board", board: scope.conversationId },
      );
      if (container === "muted") return { state: "muted", revision: latest };
    } else if (kind === null) {
      // The container kind is not confirmed: a Group or Board mute may still
      // apply, so the scope stays unconfirmed instead of guessing "chat".
      unknown = true;
    }
  }
  if (scope.botId !== null) {
    const bot = consider({ kind: "bot", bot: scope.botId });
    if (bot === "muted") return { state: "muted", revision: latest };
  }
  return { state: unknown ? "unknown" : "unmuted", revision: latest };
}

export interface AttentionGroups {
  // Waiting requests are kept exactly as the Space ordered and filtered them.
  readonly waiting: readonly AttentionEntry[];
  // Soft summons (`ping_user` / blocked-only) waiting on the User.
  readonly summons: readonly SummonAttentionItem[];
  // Blocked or failed Tasks waiting on the User.
  readonly taskRequests: readonly TaskRequestAttentionItem[];
  // Failed Tasks this User may reopen from the current container authority.
  readonly retryable: readonly BoardTaskOutcome[];
  // Failed Tasks that are still readable but cannot be retried here: a lost
  // write Grant, an archived Board, or a container whose authority is not
  // confirmed in the lists this page holds. They never count as waiting,
  // retryable, or finished, and never offer Retry.
  readonly progress: readonly BoardTaskOutcome[];
  // Completed Tasks, one row per Task regardless of how many Files or Pages
  // the Thread delivered.
  readonly done: readonly BoardTaskOutcome[];
  readonly counts: AttentionGroupCounts;
}

export interface OutcomeDeliverable {
  readonly key: string;
  readonly kind: "file" | "page";
  readonly id: string;
  readonly label: string;
}

export const EMPTY_ATTENTION_GROUPS: AttentionGroups = {
  waiting: [],
  summons: [],
  taskRequests: [],
  retryable: [],
  progress: [],
  done: [],
  counts: { waiting: 0, retryable: 0, progress: 0, done: 0 },
};

function readsGroup(group: Group, account: Account): boolean {
  if (group.owner === account.id) return true;
  if (group.everyone !== undefined) return true;
  return group.members.some(
    (known) => known.member.kind === "user" && known.member.id === account.id,
  );
}

function groupAllowsPost(group: Group, account: Account): boolean {
  return canPostGroup(group, account);
}

// One outcome per Task: a later state the server reports wins, and the newest
// state decides the group. Files and Pages are never used as Task identity.
function latestByTask(outcomes: readonly BoardTaskOutcome[]): BoardTaskOutcome[] {
  const latest = new Map<string, BoardTaskOutcome>();
  for (const outcome of outcomes) {
    if (outcome.state !== "failed" && outcome.state !== "completed") continue;
    const existing = latest.get(outcome.task);
    if (existing === undefined || compareSeq(outcome.seq, existing.seq) > 0) {
      latest.set(outcome.task, outcome);
    }
  }
  return [...latest.values()];
}

// A plain snapshot so later renders read the outcome outside a tracking scope
// without touching a reactive store proxy.
function snapshotOutcome(outcome: BoardTaskOutcome): BoardTaskOutcome {
  return {
    ...outcome,
    files: outcome.files?.map((file) => ({ ...file })),
    pages: outcome.pages?.map((page) => ({ ...page })),
  };
}

export function projectAttentionGroups(input: AttentionGroupsInput): AttentionGroups {
  const { account, boards, groups, entries } = input;
  const summons = input.summons ?? [];
  const taskRequests = input.taskRequests ?? [];
  const retryable: BoardTaskOutcome[] = [];
  const progress: BoardTaskOutcome[] = [];
  const done: BoardTaskOutcome[] = [];

  for (const outcome of latestByTask(input.outcomes)) {
    const board = boards.find((known) => known.board === outcome.board);
    const group =
      board === undefined ? groups.find((known) => known.id === outcome.board) : undefined;

    // A known container whose Grants no longer let this User read it drops its
    // outcome here; an attention refresh removes it from the Space's list too.
    // A container missing from the lists (for example while Boards are still
    // loading) keeps the result the Space delivered, but its authority is
    // unconfirmed, so it never offers Retry.
    if (board !== undefined) {
      if (!canReadBoard(board, account)) continue;
    } else if (group !== undefined) {
      if (!readsGroup(group, account)) continue;
    }

    const canRetry =
      (board !== undefined && !board.archived && canPostBoard(board, account)) ||
      (group !== undefined && groupAllowsPost(group, account));

    if (outcome.state === "failed") {
      if (canRetry) retryable.push(snapshotOutcome(outcome));
      else progress.push(snapshotOutcome(outcome));
    } else {
      // A completed Task stays visible while its container is readable, even
      // if it is now archived: the materials were delivered to this User.
      done.push(snapshotOutcome(outcome));
    }
  }

  return {
    waiting: [...entries],
    summons: [...summons],
    taskRequests: [...taskRequests],
    retryable,
    progress,
    done,
    counts: {
      waiting: entries.length + summons.length + taskRequests.length,
      retryable: retryable.length,
      progress: progress.length,
      done: done.length,
    },
  };
}

// Direct File and Page entries from completed Tasks only, deduplicated by
// their own identity and capped for the digest card. A failed Task's Thread
// can carry Files too, but those are not deliverables of finished work.
export function outcomeDeliverables(
  done: readonly BoardTaskOutcome[],
  limit = 4,
): OutcomeDeliverable[] {
  const entries: OutcomeDeliverable[] = [];
  const seen = new Set<string>();
  for (const outcome of done) {
    for (const file of outcome.files ?? []) {
      const key = `file:${file.id}`;
      if (seen.has(key)) continue;
      seen.add(key);
      entries.push({
        key,
        kind: "file",
        id: file.id,
        label: file.name ?? "",
      });
    }
    for (const page of outcome.pages ?? []) {
      const key = `page:${page.id}`;
      if (seen.has(key)) continue;
      seen.add(key);
      entries.push({
        key,
        kind: "page",
        id: page.id,
        label: page.title ?? "",
      });
    }
  }
  return entries.slice(0, limit);
}
