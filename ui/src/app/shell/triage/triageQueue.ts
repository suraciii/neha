// The pure queue model behind the morning triage deck: which waiting items
// join one round, how they sort, how the progress denominator moves, and when
// a vertical swipe counts as a real gesture.
import type {
  AttentionConversationKind,
  AttentionEntry,
  AttentionItem,
  BoardTaskOutcome,
  BoardView,
  Bot,
  Chat,
  Group,
  SummonAttentionItem,
  TaskRequestAttentionItem,
} from "@/shared/api";
import { isGroup } from "@/shared/api";
import { attentionId } from "@/shared/lib/domain";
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

function threadOfEntry(entry: AttentionEntry): string | null {
  if (entry.kind === "approval") {
    return entry.approval.thread ?? null;
  }
  if (entry.kind === "credential") return entry.request.thread ?? null;
  return null;
}

function conversationKindOf(
  id: string,
  entry: AttentionEntry | undefined,
  input: TriageQueueInput,
): AttentionConversationKind {
  if ((input.groups ?? []).some((group) => group.id === id)) return "group";
  if ((input.chats ?? []).some((chat) => chat.id === id)) return "chat";
  if ((input.boards ?? []).some((board) => board.board === id)) return "board";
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

// Expiring items lead by deadline. Every other bucket keeps one container's
// items adjacent, ordering the container groups by their earliest item and the
// items inside each group by their creation instant.
export function sortTriageItems(
  items: readonly TriageItem[],
  now: number = Date.now(),
): TriageItem[] {
  const bucketed = items.map((item) => ({ ...item, bucket: triageBucket(item, now) }));
  const ordered: TriageItem[] = [];
  const expiring = bucketed.filter((item) => item.bucket === 0).sort(compareExpires);
  ordered.push(...expiring);
  const groups = new Map<string, TriageItem[]>();
  for (const item of bucketed) {
    if (item.bucket === 0) continue;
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
  return ordered;
}

function rawItemMap(items: readonly AttentionItem[] | undefined): Map<string, AttentionItem> {
  const map = new Map<string, AttentionItem>();
  for (const item of items ?? []) map.set(item.id, item);
  return map;
}

export function buildTriageItems(input: TriageQueueInput): TriageItem[] {
  const raw = rawItemMap(input.attentionItems);
  const waitItems: TriageItem[] = [];
  const seen = new Set<string>();

  for (const entry of input.entries) {
    const key = attentionId(entry);
    if (seen.has(key)) continue;
    seen.add(key);
    const meta = raw.get(key);
    const conversationId =
      entry.conversationId ??
      entry.conversation?.id ??
      (entry.kind === "approval"
        ? "conversation" in entry.approval
          ? entry.approval.conversation
          : entry.approval.chat
        : entry.kind === "question"
          ? entry.question.chat
          : entry.kind === "credential"
            ? entry.request.chat
            : "");
    if (conversationId === "") continue;
    const conversationKind =
      meta?.conversation_kind ?? conversationKindOf(conversationId, entry, input);
    const conversationName = conversationNameOf(conversationId, conversationKind, input);
    const threadId = threadOfEntry(entry);
    const botId =
      entry.bot ??
      (entry.kind === "approval"
        ? entry.approval.bot
        : entry.kind === "question"
          ? entry.question.bot
          : entry.kind === "credential"
            ? entry.request.bot
            : null);
    const botName = botNameOf(botId, input, entry.botName);
    const summary = summaryOfEntry(entry);
    const title = conversationKind === "chat" ? summary || conversationName : conversationName;
    const quick = quickForEntry(entry);
    const createdAt = meta?.created_at ?? uuidV7Time(key);
    const expiresAt = meta?.expires_at ?? expiresAtOfEntry(entry);
    waitItems.push({
      key,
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
    });
  }

  // A hard wait already owns its container's slot; older summons or Task
  // requests in that same topic wait until the hard wait is answered.
  const hardContainers = new Set(waitItems.map((item) => item.containerKey));
  const coveredTasks = new Set<string>();
  const summonItems: TriageItem[] = [];
  for (const summon of input.summons ?? []) {
    for (const task of summon.tasks ?? []) coveredTasks.add(task);
    const key = `summon:${summon.summon}`;
    if (seen.has(key)) continue;
    seen.add(key);
    const conversationId = summon.conversation;
    const conversationKind = summon.conversation_kind;
    const threadId = summon.thread ?? null;
    const containerKey = `${conversationId}\u0000${threadId ?? ""}`;
    if (hardContainers.has(containerKey)) continue;
    const conversationName = conversationNameOf(conversationId, conversationKind, input);
    const botName = botNameOf(summon.bot, input);
    const kind: TriageItemKind =
      summon.kind === "review" ? "review" : summon.kind == null ? "blocked" : "summon";
    const reason = summon.reason.trim();
    const title = conversationKind === "chat" ? reason || conversationName : conversationName;
    summonItems.push({
      key,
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
    });
  }

  const taskItems: TriageItem[] = [];
  for (const request of input.taskRequests ?? []) {
    const key = `task:${request.task}`;
    if (seen.has(key)) continue;
    if (coveredTasks.has(request.task)) continue;
    seen.add(key);
    const conversationId = request.board;
    const conversationKind = request.conversation_kind;
    const threadId = request.thread;
    const containerKey = `${conversationId}\u0000${threadId}`;
    if (hardContainers.has(containerKey)) continue;
    const conversationName =
      request.board_name || conversationNameOf(conversationId, conversationKind, input);
    const botName = botNameOf(request.bot ?? null, input);
    const kind: TriageItemKind = request.kind === "blocked" ? "blocked" : "failed";
    const title = request.title?.trim() || conversationName;
    taskItems.push({
      key,
      source: "task_request",
      kind,
      taskRequest: request,
      conversationId,
      conversationKind,
      threadId,
      focusMessageId: null,
      botId: request.bot ?? null,
      botName,
      conversationName,
      title,
      summary: request.reason?.trim() || title,
      createdAt: request.created_at,
      expiresAt: null,
      containerKey,
      quick: false,
      bucket: 3,
    });
  }

  return sortTriageItems([...waitItems, ...summonItems, ...taskItems]);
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
  if (!input.initialized) {
    const order = input.liveKeys.filter((key) => !input.handledKeys.has(key));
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
    (key) => !previousSet.has(key) && !input.handledKeys.has(key) && !kept.has(key),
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

export function doneOutcomes(outcomes: readonly BoardTaskOutcome[]): BoardTaskOutcome[] {
  const latest = new Map<string, BoardTaskOutcome>();
  for (const outcome of outcomes) {
    if (outcome.state !== "completed" && outcome.state !== "failed") continue;
    const existing = latest.get(outcome.task);
    if (existing === undefined || compareKeys(outcome.seq, existing.seq) > 0) {
      latest.set(outcome.task, outcome);
    }
  }
  return [...latest.values()];
}
