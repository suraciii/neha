// The pure queue model behind the morning triage deck: which waiting items
// join one round, how they sort, how the progress denominator moves, and when
// a vertical swipe counts as a real gesture.
import type {
  Approval,
  AttentionConversationKind,
  AttentionEntry,
  AttentionItem,
  BoardView,
  Bot,
  Chat,
  Computer,
  Group,
  NotificationScope,
  SummonAttentionItem,
  TaskRequestAttentionItem,
  TaskView,
} from "@/shared/api";
import { isGroup } from "@/shared/api";
import {
  type AttentionMuteLookup,
  type AttentionMuteScope,
  type AttentionMuteState,
  attentionEntryBotId,
  attentionEntryConversationId,
  attentionId,
  attentionMemberIdentities,
  attentionScopeMuteState,
  isSoloOwnerBoard,
  isSoloOwnerContainer,
  resolveAttentionScope,
} from "@/shared/lib/domain";
import { readQuestionInput } from "@/widgets/answer-cards";

// An expiring item moves ahead of everything else inside this window.
export const EXPIRY_SOON_MS = 15 * 60_000;

// The mobile gesture floor: a slow or diagonal drag never changes the card.
export const SWIPE_MIN_DY = 72;
export const SWIPE_AXIS_RATIO = 1.5;
export const SWIPE_MIN_VELOCITY = 0.16;

export type TriageItemKind =
  | "approval"
  | "question"
  | "credential"
  | "control_request"
  | "summon"
  | "review"
  | "blocked"
  | "failed";

export type TriageItemSource = "wait" | "summon" | "task_request";

export type TriageBucket = 0 | 1 | 2 | 3;

// Where the full-conversation control sends the reader while the deck waits
// suspended behind the shell's return bar.
export interface TriageConversationTarget {
  conversationId: string;
  conversationKind: "chat" | "group" | "board";
  threadId?: string | null;
  messageId?: string | null;
  requestId?: string | null;
  taskId?: string | null;
}

export interface TriageItem {
  key: string;
  // The request round identity for this item. It stays stable across an
  // ordinary refresh of the same request and changes when the same Task
  // re-enters a new blocked/failed round.
  identity: string;
  source: TriageItemSource;
  kind: TriageItemKind;
  entry?: AttentionEntry;
  summon?: SummonAttentionItem;
  taskRequest?: TaskRequestAttentionItem;
  conversationId: string;
  conversationKind: AttentionConversationKind;
  threadId: string | null;
  focusMessageId: string | null;
  botId: string | null;
  botName: string;
  conversationName: string;
  title: string;
  summary: string;
  createdAt: string | null;
  expiresAt: string | null;
  containerKey: string;
  quick: boolean;
  bucket: TriageBucket;
}

// The internal round key for handled/settling/draft state. Task requests use
// their request-round identity; every other item key already names one unique
// request.
export function triageRoundKey(item: Pick<TriageItem, "key" | "source" | "identity">): string {
  return item.source === "task_request" ? item.identity : item.key;
}

export interface TriageQueueInput {
  entries: readonly AttentionEntry[];
  summons?: readonly SummonAttentionItem[];
  taskRequests?: readonly TaskRequestAttentionItem[];
  boards?: readonly BoardView[];
  groups?: readonly Group[];
  chats?: readonly Chat[];
  bots?: readonly Bot[];
  // The raw attention_list items, when the shell holds them, so the queue can
  // read each item's server-created instant and deadline.
  attentionItems?: readonly AttentionItem[];
  // The User's notification mutes. The Space applies them to its authoritative
  // waiting count, so the queue drops the same muted containers.
  notificationMuted?: (scope: NotificationScope) => boolean;
  // The three-state mute lookup used by the shell: a scope whose table read has
  // not succeeded stays unconfirmed and is not surfaced in the deck.
  notificationMuteState?: AttentionMuteLookup;
  // Whether a known mute is a current-generation fact; an old-generation
  // conservative carry is treated as unconfirmed rather than as a resolved mute.
  notificationMuteCurrent?: (scope: NotificationScope) => boolean;
  // Board Tasks, so a Board question resolves its Task Thread root.
  tasks?: readonly TaskView[];
  // The current instant used to classify expiring items.
  now?: number;
}

const UUID_V7 = /^([0-9a-f]{8})-([0-9a-f]{4})-7[0-9a-f]{3}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

// Identifiers are UUIDv7 in production, whose first 48 bits are the creation
// instant at millisecond precision. Fixtures with short ids return null and
// fall back to the server's raw item metadata or their incoming order.
export function uuidV7Time(id: string): string | null {
  const match = UUID_V7.exec(id);
  if (match === null) return null;
  const millis = Number.parseInt(`${match[1]}${match[2]}`, 16);
  if (!Number.isFinite(millis)) return null;
  return new Date(millis).toISOString();
}

function parseTime(value: string | null | undefined): number | null {
  if (value === null || value === undefined || value === "") return null;
  const parsed = Date.parse(value);
  return Number.isFinite(parsed) ? parsed : null;
}

function compareKeys(left: string, right: string): number {
  return left < right ? -1 : left > right ? 1 : 0;
}

function compareCreated(left: TriageItem, right: TriageItem): number {
  const leftAt = parseTime(left.createdAt) ?? Number.MAX_SAFE_INTEGER;
  const rightAt = parseTime(right.createdAt) ?? Number.MAX_SAFE_INTEGER;
  if (leftAt !== rightAt) return leftAt - rightAt;
  return compareKeys(left.key, right.key);
}

function compareExpires(left: TriageItem, right: TriageItem): number {
  const leftAt = parseTime(left.expiresAt) ?? Number.MAX_SAFE_INTEGER;
  const rightAt = parseTime(right.expiresAt) ?? Number.MAX_SAFE_INTEGER;
  if (leftAt !== rightAt) return leftAt - rightAt;
  return compareCreated(left, right);
}

function isQuestionQuick(entry: AttentionEntry): boolean {
  if (entry.kind !== "question") return false;
  const input = readQuestionInput(entry.question.input);
  return input.fields.length === 0 && !input.multi && input.options.length > 0;
}

function quickForEntry(entry: AttentionEntry): boolean {
  if (
    entry.kind === "approval" ||
    entry.kind === "credential" ||
    entry.kind === "control_request"
  ) {
    return true;
  }
  return isQuestionQuick(entry);
}

function threadOfEntry(
  entry: AttentionEntry,
  conversationId: string,
  conversationKind: AttentionConversationKind,
  input: TriageQueueInput,
): string | null {
  if (entry.kind === "approval") {
    return entry.approval.thread ?? null;
  }
  if (entry.kind === "credential") return entry.request.thread ?? null;
  if (conversationKind === "group") {
    const group = (input.groups ?? []).find((known) => known.id === conversationId);
    const run =
      entry.kind === "question"
        ? entry.question.run
        : entry.kind === "control_request"
          ? entry.run
          : null;
    if (run !== null) {
      const thread = group?.active_runs?.find((known) => known.run === run)?.thread_id;
      if (thread !== undefined && thread !== "") return thread;
    }
    if (entry.kind === "question") return null;
  }
  if (entry.kind === "question" && conversationKind === "board") {
    const tasks = input.tasks ?? [];
    const task =
      tasks.find(
        (known) => known.group === conversationId && known.active_run === entry.question.run,
      ) ??
      tasks.find(
        (known) =>
          known.group === conversationId &&
          (known.thread === entry.question.message ||
            known.root_message === entry.question.message),
      );
    return task?.thread ?? null;
  }
  return null;
}

function muteStateOf(input: TriageQueueInput, scope: AttentionMuteScope): AttentionMuteState {
  const muted = input.notificationMuted;
  const lookup: AttentionMuteLookup | undefined =
    input.notificationMuteState ??
    (muted === undefined ? undefined : (scope) => (muted(scope) ? "muted" : "unmuted"));
  return attentionScopeMuteState(lookup, scope, input.notificationMuteCurrent);
}

function suppressionKey(
  conversationId: string,
  threadId: string | null,
  botId: string | null,
): string {
  return `${conversationId}\u0000${threadId ?? ""}\u0000${botId ?? ""}`;
}

function confirmedKindOf(id: string, input: TriageQueueInput): AttentionConversationKind | null {
  if ((input.groups ?? []).some((group) => group.id === id)) return "group";
  if ((input.chats ?? []).some((chat) => chat.id === id)) return "chat";
  if ((input.boards ?? []).some((board) => board.board === id)) return "board";
  return null;
}

function conversationKindOf(
  id: string,
  entry: AttentionEntry | undefined,
  input: TriageQueueInput,
): AttentionConversationKind {
  const confirmed = confirmedKindOf(id, input);
  if (confirmed !== null) return confirmed;
  if (entry?.conversation !== null && entry?.conversation !== undefined) {
    return isGroup(entry.conversation) ? "group" : "chat";
  }
  return "chat";
}

function conversationNameOf(
  id: string,
  kind: AttentionConversationKind,
  input: TriageQueueInput,
): string {
  if (kind === "group") {
    return (input.groups ?? []).find((group) => group.id === id)?.name ?? id;
  }
  if (kind === "board") {
    return (
      (input.boards ?? []).find((board) => board.board === id)?.name ??
      (input.taskRequests ?? []).find((request) => request.board === id)?.board_name ??
      id
    );
  }
  const chat = (input.chats ?? []).find((known) => known.id === id);
  if (chat !== undefined) {
    return (input.bots ?? []).find((bot) => bot.id === chat.bot)?.name ?? id;
  }
  return id;
}

function botNameOf(
  botId: string | null,
  input: TriageQueueInput,
  fallback?: string | null,
): string {
  if (botId !== null) {
    const known = (input.bots ?? []).find((bot) => bot.id === botId);
    if (known !== undefined && known.name.trim() !== "") return known.name;
  }
  if (fallback !== undefined && fallback !== null && fallback.trim() !== "") return fallback;
  return "Bot";
}

function expiresAtOfEntry(entry: AttentionEntry): string | null {
  if (entry.kind === "approval") return entry.approval.expires_at ?? null;
  if (entry.kind === "question") return entry.question.expires_at ?? null;
  if (entry.kind === "credential") return entry.request.expires_at ?? null;
  return null;
}

function summaryOfEntry(entry: AttentionEntry): string {
  if (entry.kind === "question") return entry.question.input.text.trim() || entry.detail;
  return entry.detail.trim();
}

export function triageBucket(
  item: Pick<TriageItem, "expiresAt" | "quick" | "kind">,
  now: number,
): TriageBucket {
  const deadline = parseTime(item.expiresAt);
  if (deadline !== null && deadline - now <= EXPIRY_SOON_MS) return 0;
  if (item.quick) return 1;
  if (item.kind === "failed") return 2;
  return 3;
}

// Bucket 0 (expiring) leads by deadline; the remaining buckets keep their
// priority (1 one-tap decisions, 2 failed tasks, 3 blocked/soft summons and
// thinking) and only group one container's items adjacent inside the same bucket.
export function sortTriageItems(
  items: readonly TriageItem[],
  now: number = Date.now(),
): TriageItem[] {
  const bucketed = items.map((item) => ({ ...item, bucket: triageBucket(item, now) }));
  const ordered: TriageItem[] = [];
  for (const bucket of [0, 1, 2, 3] as const) {
    const inBucket = bucketed.filter((item) => item.bucket === bucket);
    if (inBucket.length === 0) continue;
    if (bucket === 0) {
      ordered.push(...inBucket.sort(compareExpires));
      continue;
    }
    const groups = new Map<string, TriageItem[]>();
    for (const item of inBucket) {
      const list = groups.get(item.containerKey);
      if (list === undefined) groups.set(item.containerKey, [item]);
      else list.push(item);
    }
    const orderedGroups = [...groups.entries()]
      .map(([key, list]) => {
        const sorted = [...list].sort(compareCreated);
        const earliest = parseTime(sorted[0]?.createdAt) ?? Number.MAX_SAFE_INTEGER;
        return { key, list: sorted, earliest };
      })
      .sort((left, right) => left.earliest - right.earliest || compareKeys(left.key, right.key));
    for (const group of orderedGroups) ordered.push(...group.list);
  }
  return ordered;
}

function rawItemMap(items: readonly AttentionItem[] | undefined): Map<string, AttentionItem> {
  const map = new Map<string, AttentionItem>();
  for (const item of items ?? []) map.set(item.id, item);
  return map;
}

export interface TriageProjection {
  // The confirmed-unmuted items the deck may show.
  items: TriageItem[];
  // Items present in the projection but temporarily hidden because their mute
  // scope is unknown or muted. They keep their place/selection but never render.
  withheld: TriageItem[];
  // Withheld keys whose mute is a current-generation confirmed fact. They stay
  // in the order for an in-place restore on unmute, but they no longer count as
  // work waiting for the User.
  mutedKeys: string[];
}

export function buildTriageProjection(input: TriageQueueInput): TriageProjection {
  const raw = rawItemMap(input.attentionItems);
  const identities = attentionMemberIdentities({
    entries: input.entries,
    summons: input.summons,
    taskRequests: input.taskRequests,
    attentionItems: input.attentionItems,
  });
  const identityOf = (key: string): string => identities.get(key) ?? key;
  const waitItems: TriageItem[] = [];
  const withheldWaitItems: TriageItem[] = [];
  const mutedKeys: string[] = [];
  const seen = new Set<string>();
  const withheldSeen = new Set<string>();
  const hardContainers = new Set<string>();
  const withheldHardContainers = new Set<string>();

  for (const entry of input.entries) {
    const key = attentionId(entry);
    if (seen.has(key) || withheldSeen.has(key)) continue;
    const meta = raw.get(key);
    const scope = resolveAttentionScope(
      {
        raw: meta,
        conversationId: attentionEntryConversationId(entry),
        botId: attentionEntryBotId(entry),
      },
      input,
    );
    const conversationId = scope.conversationId;
    if (conversationId === null) continue;
    const scopeKind = scope.conversationKind;
    const conversationKind = scopeKind ?? conversationKindOf(conversationId, entry, input);
    const threadId = threadOfEntry(entry, conversationId, conversationKind, input);
    const botId = scope.botId;
    const mute = muteStateOf(input, scope);
    const conversationName = conversationNameOf(conversationId, conversationKind, input);
    const botName = botNameOf(botId, input, entry.botName);
    const summary = summaryOfEntry(entry);
    const title = conversationKind === "chat" ? summary || conversationName : conversationName;
    const quick = quickForEntry(entry);
    const createdAt = meta?.created_at ?? uuidV7Time(key);
    const expiresAt = meta?.expires_at ?? expiresAtOfEntry(entry);
    const item: TriageItem = {
      key,
      identity: identityOf(key),
      source: "wait",
      kind: entry.kind,
      entry,
      conversationId,
      conversationKind,
      threadId,
      focusMessageId: entry.kind === "question" ? entry.question.message : null,
      botId,
      botName,
      conversationName,
      title,
      summary: summary || title,
      createdAt,
      expiresAt,
      containerKey: `${conversationId}\u0000${threadId ?? ""}`,
      quick,
      bucket: 0,
    };
    if (mute !== "unmuted") {
      withheldSeen.add(key);
      withheldHardContainers.add(suppressionKey(conversationId, threadId, botId));
      withheldWaitItems.push(item);
      if (mute === "muted") mutedKeys.push(key);
      continue;
    }
    seen.add(key);
    hardContainers.add(suppressionKey(conversationId, threadId, botId));
    waitItems.push(item);
  }

  const coveredTasks = new Set<string>();
  const summonContainers = new Set<string>();
  const withheldSummonContainers = new Set<string>();
  const summonMessageKeys = new Set<string>();
  const withheldSummonMessageKeys = new Set<string>();
  const summonItems: TriageItem[] = [];
  const withheldSummonItems: TriageItem[] = [];
  for (const summon of input.summons ?? []) {
    const key = `summon:${summon.summon}`;
    if (seen.has(key) || withheldSeen.has(key)) continue;
    const scope = resolveAttentionScope(
      {
        raw: {
          conversation: summon.conversation,
          conversation_kind: summon.conversation_kind,
          bot: summon.bot,
        },
      },
      input,
    );
    const conversationId = scope.conversationId ?? summon.conversation;
    const conversationKind = scope.conversationKind ?? summon.conversation_kind;
    const threadId = summon.thread ?? null;
    const mute = muteStateOf(input, scope);
    const containerKey = `${conversationId}\u0000${threadId ?? ""}`;
    const suppression = suppressionKey(conversationId, threadId, summon.bot);
    const messageKey = `${containerKey}\u0000${summon.message}`;
    const visibleBlocked = hardContainers.has(suppression) || summonMessageKeys.has(messageKey);
    if (
      visibleBlocked ||
      withheldHardContainers.has(suppression) ||
      withheldSummonMessageKeys.has(messageKey)
    ) {
      continue;
    }
    const conversationName = conversationNameOf(conversationId, conversationKind, input);
    const botName = botNameOf(summon.bot, input);
    const kind: TriageItemKind =
      summon.kind === "review" ? "review" : summon.kind == null ? "blocked" : "summon";
    const reason = summon.reason.trim();
    const title = conversationKind === "chat" ? reason || conversationName : conversationName;
    const item: TriageItem = {
      key,
      identity: identityOf(key),
      source: "summon",
      kind,
      summon,
      conversationId,
      conversationKind,
      threadId,
      focusMessageId: summon.message,
      botId: summon.bot,
      botName,
      conversationName,
      title,
      summary: reason || title,
      createdAt: summon.created_at,
      expiresAt: null,
      containerKey,
      quick: false,
      bucket: 3,
    };
    if (mute !== "unmuted") {
      withheldSeen.add(key);
      withheldSummonMessageKeys.add(messageKey);
      withheldSummonContainers.add(suppression);
      withheldSummonItems.push(item);
      if (mute === "muted") mutedKeys.push(key);
      continue;
    }
    seen.add(key);
    summonMessageKeys.add(messageKey);
    summonContainers.add(suppression);
    for (const task of summon.tasks ?? []) coveredTasks.add(task);
    summonItems.push(item);
  }

  const taskItems: TriageItem[] = [];
  const withheldTaskItems: TriageItem[] = [];
  for (const request of input.taskRequests ?? []) {
    const key = `task:${request.task}`;
    if (seen.has(key) || withheldSeen.has(key)) continue;
    if (coveredTasks.has(request.task)) continue;
    const scope = resolveAttentionScope(
      {
        raw: {
          conversation: request.board,
          conversation_kind: request.conversation_kind,
          bot: request.bot ?? null,
        },
      },
      input,
    );
    const conversationId = scope.conversationId ?? request.board;
    const conversationKind = scope.conversationKind ?? request.conversation_kind;
    const threadId = request.thread;
    const botId = scope.botId;
    const mute = muteStateOf(input, scope);
    const containerKey = `${conversationId}\u0000${threadId}`;
    const suppression = suppressionKey(conversationId, threadId, botId);
    const visibleBlocked = hardContainers.has(suppression) || summonContainers.has(suppression);
    if (
      visibleBlocked ||
      withheldHardContainers.has(suppression) ||
      withheldSummonContainers.has(suppression)
    ) {
      continue;
    }
    const conversationName =
      request.board_name || conversationNameOf(conversationId, conversationKind, input);
    const botName = botNameOf(botId, input);
    const kind: TriageItemKind = request.kind === "blocked" ? "blocked" : "failed";
    const title = request.title?.trim() || conversationName;
    const item: TriageItem = {
      key,
      identity: identityOf(key),
      source: "task_request",
      kind,
      taskRequest: request,
      conversationId,
      conversationKind,
      threadId,
      focusMessageId: null,
      botId,
      botName,
      conversationName,
      title,
      summary: request.reason?.trim() || title,
      createdAt: request.created_at,
      expiresAt: null,
      containerKey,
      quick: false,
      bucket: 3,
    };
    if (mute !== "unmuted") {
      withheldSeen.add(key);
      withheldTaskItems.push(item);
      if (mute === "muted") mutedKeys.push(key);
      continue;
    }
    seen.add(key);
    taskItems.push(item);
  }

  return {
    items: sortTriageItems([...waitItems, ...summonItems, ...taskItems], input.now),
    withheld: sortTriageItems(
      [...withheldWaitItems, ...withheldSummonItems, ...withheldTaskItems].filter(
        (item) => !seen.has(item.key),
      ),
      input.now,
    ),
    mutedKeys,
  };
}

export function buildTriageItems(input: TriageQueueInput): TriageItem[] {
  return buildTriageProjection(input).items;
}

// How many live requests the deck withheld because their mute scope is not
// confirmed yet. The finish card must not claim the round is cleared while
// such a request still exists.
export function unconfirmedAttentionCount(input: TriageQueueInput): number {
  const raw = rawItemMap(input.attentionItems);
  const seen = new Set<string>();
  let count = 0;
  for (const entry of input.entries) {
    const key = attentionId(entry);
    if (seen.has(key)) continue;
    const meta = raw.get(key);
    const scope = resolveAttentionScope(
      {
        raw: meta,
        conversationId: attentionEntryConversationId(entry),
        botId: attentionEntryBotId(entry),
      },
      input,
    );
    if (scope.conversationId === null) continue;
    const state = muteStateOf(input, scope);
    if (state === "muted") continue;
    seen.add(key);
    if (state === "unknown") count += 1;
  }
  for (const summon of input.summons ?? []) {
    const key = `summon:${summon.summon}`;
    if (seen.has(key)) continue;
    const state = muteStateOf(
      input,
      resolveAttentionScope(
        {
          raw: {
            conversation: summon.conversation,
            conversation_kind: summon.conversation_kind,
            bot: summon.bot,
          },
        },
        input,
      ),
    );
    if (state === "muted") continue;
    seen.add(key);
    if (state === "unknown") count += 1;
  }
  for (const request of input.taskRequests ?? []) {
    const key = `task:${request.task}`;
    if (seen.has(key)) continue;
    const state = muteStateOf(
      input,
      resolveAttentionScope(
        {
          raw: {
            conversation: request.board,
            conversation_kind: request.conversation_kind,
            bot: request.bot ?? null,
          },
        },
        input,
      ),
    );
    if (state === "muted") continue;
    seen.add(key);
    if (state === "unknown") count += 1;
  }
  return count;
}

export function partitionQueue(items: readonly TriageItem[]): {
  expiring: TriageItem[];
  pending: TriageItem[];
} {
  const expiring: TriageItem[] = [];
  const pending: TriageItem[] = [];
  for (const item of items) {
    if (item.bucket === 0) expiring.push(item);
    else pending.push(item);
  }
  return { expiring, pending };
}

export function triageProgress(
  order: readonly string[],
  currentKey: string | null,
  handled: number,
): { position: number; total: number } {
  const total = handled + order.length;
  if (order.length === 0) return { position: total, total };
  const index = currentKey === null ? 0 : Math.max(0, order.indexOf(currentKey));
  return { position: handled + index + 1, total };
}

export interface TriageOrderReconcileInput {
  previousOrder: readonly string[];
  liveKeys: readonly string[];
  currentKey: string | null;
  handledKeys: ReadonlySet<string>;
  // When provided, handledKeys are round identities and liveIdentities maps
  // each live item key to its current round identity. A new round of the same
  // Task key is then no longer suppressed by an earlier round's handled mark.
  handledRounds?: ReadonlySet<string>;
  liveIdentities?: ReadonlyMap<string, string>;
  // A key in its short success receipt stays on screen until the receipt ends.
  settlingKey?: string | null;
  initialized: boolean;
}

export interface TriageOrderReconcileResult {
  order: string[];
  added: string[];
  removed: string[];
  currentKey: string | null;
  currentRemoved: boolean;
  initialized: boolean;
}

// Keeps the user's order (including a moved-to-end card) while reconciling the
// authoritative live set: new T1 items append at the end, removed items leave,
// and the current card moves to its nearest remaining neighbour.
export function reconcileTriageOrder(input: TriageOrderReconcileInput): TriageOrderReconcileResult {
  const liveSet = new Set(input.liveKeys);
  const settled = input.settlingKey ?? null;
  const isHandled = (key: string): boolean => {
    if (input.handledRounds !== undefined && input.liveIdentities !== undefined) {
      return input.handledRounds.has(input.liveIdentities.get(key) ?? key);
    }
    return input.handledKeys.has(key);
  };
  if (!input.initialized) {
    const order = input.liveKeys.filter((key) => !isHandled(key));
    const currentKey =
      input.currentKey !== null && order.includes(input.currentKey)
        ? input.currentKey
        : (order[0] ?? null);
    return {
      order,
      added: [],
      removed: [],
      currentKey,
      currentRemoved: false,
      initialized: true,
    };
  }
  const previous = input.previousOrder;
  const previousSet = new Set(previous);
  const order = previous.filter((key) => liveSet.has(key) || key === settled);
  const kept = new Set(order);
  const added = input.liveKeys.filter(
    (key) => !previousSet.has(key) && !isHandled(key) && !kept.has(key),
  );
  order.push(...added);
  const removed = previous.filter((key) => !liveSet.has(key) && key !== settled);
  const currentStillPresent = input.currentKey !== null && order.includes(input.currentKey);
  let currentKey = currentStillPresent ? input.currentKey : null;
  if (currentKey === null) {
    const previousIndex = input.currentKey === null ? -1 : previous.indexOf(input.currentKey);
    if (previousIndex >= 0) {
      for (let index = previousIndex; index < previous.length; index += 1) {
        const candidate = previous[index];
        if (candidate !== undefined && order.includes(candidate)) {
          currentKey = candidate;
          break;
        }
      }
      if (currentKey === null) {
        for (let index = previousIndex - 1; index >= 0; index -= 1) {
          const candidate = previous[index];
          if (candidate !== undefined && order.includes(candidate)) {
            currentKey = candidate;
            break;
          }
        }
      }
    }
    if (currentKey === null) currentKey = order[0] ?? null;
  }
  return {
    order,
    added,
    removed,
    currentKey,
    currentRemoved:
      input.currentKey !== null && !liveSet.has(input.currentKey) && input.currentKey !== settled,
    initialized: true,
  };
}

export function moveKeyToEnd(order: readonly string[], key: string): string[] {
  if (!order.includes(key)) return [...order];
  return [...order.filter((known) => known !== key), key];
}

// The nearest card the deck can actually show from `order`: the anchor itself
// when it is visible, otherwise the next visible key after it, then the one
// before it, then the first visible key. Hidden/withheld keys never win over a
// visible neighbour, so a temporarily muted current card cannot strand the deck
// on an empty preview while another card is still answerable.
export function nearestVisibleKey(
  order: readonly string[],
  anchor: string | null,
  visible: ReadonlySet<string>,
): string | null {
  if (anchor !== null && visible.has(anchor)) return anchor;
  const index = anchor === null ? -1 : order.indexOf(anchor);
  if (index >= 0) {
    for (let cursor = index + 1; cursor < order.length; cursor += 1) {
      const key = order[cursor];
      if (key !== undefined && visible.has(key)) return key;
    }
    for (let cursor = index - 1; cursor >= 0; cursor -= 1) {
      const key = order[cursor];
      if (key !== undefined && visible.has(key)) return key;
    }
  }
  for (const key of order) {
    if (visible.has(key)) return key;
  }
  return null;
}

export interface VerticalSwipeInput {
  dx: number;
  dy: number;
  elapsedMs: number;
  // The gesture began inside a scrollable reading pane.
  fromScrollable: boolean;
  atTop: boolean;
  atBottom: boolean;
  interactive: boolean;
  hasPrevious: boolean;
  canMoveEnd: boolean;
  receiptActive: boolean;
  fromReceipt: boolean;
}

export type VerticalSwipeAction = "move-end" | "restore-moved" | "previous" | null;

// Only vertical swipes count: up moves the card to the end of the queue and
// down returns to the previous card. Horizontal motion never decides anything.
export function evaluateVerticalSwipe(input: VerticalSwipeInput): VerticalSwipeAction {
  if (input.interactive) return null;
  const absY = Math.abs(input.dy);
  const absX = Math.abs(input.dx);
  if (absY < SWIPE_MIN_DY) return null;
  if (absY < absX * SWIPE_AXIS_RATIO) return null;
  const velocity = absY / Math.max(1, input.elapsedMs);
  if (velocity < SWIPE_MIN_VELOCITY) return null;
  if (input.dy < 0) {
    if (!input.canMoveEnd) return null;
    if (input.fromScrollable && !input.atBottom) return null;
    return "move-end";
  }
  if (input.fromReceipt && input.receiptActive) return "restore-moved";
  if (!input.hasPrevious) return null;
  if (input.fromScrollable && !input.atTop) return null;
  return "previous";
}

export interface TriageHandledSummary {
  handled: number;
  bots: number;
}

export function summarizeHandled(
  handledKeys: ReadonlySet<string>,
  items: ReadonlyMap<string, TriageItem>,
): TriageHandledSummary {
  const bots = new Set<string>();
  for (const key of handledKeys) {
    const botId = items.get(key)?.botId;
    if (botId !== null && botId !== undefined) bots.add(botId);
  }
  return { handled: handledKeys.size, bots: bots.size };
}

export function machineOwnerFirstUse(
  approval: Approval,
  computers: readonly Computer[] | undefined,
  accountId: string,
): boolean {
  return (
    (approval.reason === "first_use_local" ||
      approval.reason === "app_access" ||
      approval.reason === "app_foreground") &&
    (computers ?? []).some(
      (computer) => computer.id === approval.computer && computer.owner === accountId,
    )
  );
}

export function approvalCanLast(
  entry: AttentionEntry,
  approval: Approval,
  boards: readonly BoardView[],
  bots: readonly Bot[] | undefined,
  accountId: string,
): boolean {
  if (entry.conversation === null) {
    const board = boards.find((known) => known.board === entry.conversationId) ?? null;
    return board !== null && isSoloOwnerBoard(board, accountId);
  }
  if ("members" in entry.conversation) {
    return isSoloOwnerContainer(entry.conversation, accountId);
  }
  const bot = bots?.find((known) => known.id === approval.bot);
  return bot === undefined || bot.owner === accountId;
}
