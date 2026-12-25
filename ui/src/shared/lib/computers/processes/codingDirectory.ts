// The directory a Chat, Thread, or Message offers for the coding
// conversations it may read. Everything here is a pure projection over the
// Space's process rows and the caller's small lookup functions, so the list
// grouping and the safety of its titles can be tested without a browser or a
// transport.

import { locale, t } from "@/shared/i18n";
import { dayLabel, isToday, timeOfDay } from "@/shared/lib/format";
import {
  type BackgroundProcessItem,
  type CodingAgentKind,
  codingAgentLabel,
  hasReadableConversation,
  resolveCodingAgent,
} from "./processes";

export interface CodingScope {
  chat: string;
  thread?: string | null;
  originMessage?: string | null;
}

export interface CodingMessageHit {
  entry: CodingEntry;
  focusTurnId: string;
}

export interface CodingEntry {
  key: string;
  title: string;
  baseTitle: string;
  bot: string;
  botName: string | null;
  tool: CodingAgentKind;
  toolLabel: string;
  computer: string;
  computerName: string | null;
  chat: string;
  thread: string | null;
  threadTitle: string | null;
  status: "running" | "ended";
  startedAt: number | null;
  focusStartedAt: number | null;
  endedAt: number | null;
  turns: BackgroundProcessItem[];
  focusTurnId: string;
  focusIndex: number;
  focusOriginMessage: string | null;
  canStop: boolean;
}

export interface CodingGroup {
  key: string;
  title: string | null;
  commonTitle: string | null;
  entries: CodingEntry[];
}

export interface CodingDirectoryOptions {
  chat: string;
  thread?: string | null;
  originMessage?: string | null;
  group: boolean;
  botName?: (botId: string) => string | null | undefined;
  computerName?: (computerId: string) => string | null | undefined;
  topicTitle?: (threadId: string) => string | null | undefined;
  messagePreview?: (messageId: string) => string | null | undefined;
  threadOrder?: readonly string[];
}

export interface CodingDirectory {
  scope: CodingScope;
  entries: CodingEntry[];
  active: CodingEntry[];
  ended: CodingEntry[];
  groups: CodingGroup[];
  commonTitle: string | null;
  originTitle: string | null;
  historyOpenByDefault: boolean;
  byOrigin: Map<string, CodingMessageHit[]>;
  byThread: Map<string, CodingEntry[]>;
  byKey: Map<string, CodingEntry>;
  title: "coding.directory" | "coding.recent";
}

// The two facts the Space adds to a full row. They stay optional in the
// client's generated type until the wire update lands, so they are read
// defensively through this view instead of being trusted from every row.
type ExtraFields = {
  origin_message?: string | null;
  ended_at?: string | null;
};

type Item = BackgroundProcessItem & ExtraFields;

interface Row {
  item: BackgroundProcessItem;
  kind: CodingAgentKind;
  sessionId: string | null;
  startedAt: number | null;
  endedAt: number | null;
  origin: string | null;
  thread: string | null;
  index: number;
}

interface GroupDraft {
  key: string;
  thread: string | null;
  title: string | null;
  entries: CodingEntry[];
}

function compareText(left: string, right: string): number {
  return left < right ? -1 : left > right ? 1 : 0;
}

function compareStart(left: number | null, right: number | null): number {
  const leftValue = left ?? Number.POSITIVE_INFINITY;
  const rightValue = right ?? Number.POSITIVE_INFINITY;
  if (leftValue === rightValue) return 0;
  return leftValue < rightValue ? -1 : 1;
}

function parseTime(value: string | null | undefined): number | null {
  if (typeof value !== "string" || value.trim() === "") return null;
  const parsed = Date.parse(value);
  return Number.isFinite(parsed) ? parsed : null;
}

function cleanText(value: string | null | undefined): string | null {
  if (typeof value !== "string") return null;
  const trimmed = value.trim();
  return trimmed === "" ? null : trimmed;
}

function fields(item: BackgroundProcessItem): ExtraFields {
  return item as Item;
}

// Only a row the reader may inspect can name the Message that started it, and
// an older Space that never sent the field simply has no origin.
function rowOrigin(item: BackgroundProcessItem): string | null {
  if (!item.can_inspect) return null;
  return cleanText(fields(item).origin_message);
}

// The list's label is the starter's scrubbed work name. The built-in Coding
// skill prefixes it with its tool name; that exact prefix is redundant beside
// the tool label, and nothing else is stripped. A command, path, or raw prompt
// is never read as a title.
function labelTitle(item: BackgroundProcessItem, toolLabel: string): string | null {
  if (!item.can_inspect) return null;
  const label = item.label?.trim() ?? "";
  if (label === "") return null;
  const prefix = `${toolLabel} · `;
  if (!label.startsWith(prefix)) return label;
  const rest = label.slice(prefix.length).trim();
  return rest === "" ? label : rest;
}

function normalizedThread(item: BackgroundProcessItem): string | null {
  const thread = item.thread;
  return typeof thread === "string" && thread !== "" ? thread : null;
}

function rowEndedAt(item: BackgroundProcessItem): number | null {
  if (item.status !== "exited") return null;
  return parseTime(fields(item).ended_at);
}

// One conversation's physical turn, with the parsed times its chain and
// focus are decided from. Turns are kept sorted by start, then session id.
function rowOf(
  item: BackgroundProcessItem,
  kind: CodingAgentKind,
  sessionId: string | null,
  index: number,
): Row {
  return {
    item,
    kind,
    sessionId,
    startedAt: parseTime(item.started_at),
    endedAt: rowEndedAt(item),
    origin: rowOrigin(item),
    thread: normalizedThread(item),
    index,
  };
}

// A predecessor continues into the next launch only when the record proves an
// ordered hand-off: it had exited at a readable time and the next turn began
// at or after that time. Everything else — a missing time, an overlap, two
// running turns, an unknown id — starts a new segment.
function continues(previous: Row, next: Row): boolean {
  return (
    previous.item.status === "exited" &&
    previous.endedAt !== null &&
    next.startedAt !== null &&
    next.startedAt >= previous.endedAt
  );
}

function identityOf(row: Row): string | null {
  if (row.sessionId === null) return null;
  return JSON.stringify([
    row.item.chat ?? "",
    row.thread,
    row.item.bot,
    row.item.computer,
    row.kind,
    row.sessionId,
  ]);
}

function sortTurns(rows: Row[]): Row[] {
  return [...rows].sort(
    (left, right) =>
      compareStart(left.startedAt, right.startedAt) ||
      compareText(left.item.session_id, right.item.session_id) ||
      left.index - right.index,
  );
}

function splitChains(rows: Row[]): Row[][] {
  const chains: Row[][] = [];
  const byIdentity = new Map<string, Row[]>();
  for (const row of rows) {
    const identity = identityOf(row);
    if (identity === null) {
      chains.push([row]);
      continue;
    }
    const known = byIdentity.get(identity);
    if (known === undefined) byIdentity.set(identity, [row]);
    else known.push(row);
  }
  for (const group of byIdentity.values()) {
    const sorted = sortTurns(group);
    let current: Row[] = [];
    for (const row of sorted) {
      const previous = current[current.length - 1];
      if (previous !== undefined && continues(previous, row)) {
        current.push(row);
        continue;
      }
      if (current.length > 0) chains.push(current);
      current = [row];
    }
    if (current.length > 0) chains.push(current);
  }
  return chains;
}

function pickOriginHit(
  turns: BackgroundProcessItem[],
  origin: string,
): { turn: BackgroundProcessItem; index: number } | null {
  let newest = -1;
  let running = -1;
  for (let index = 0; index < turns.length; index += 1) {
    const turn = turns[index];
    if (turn === undefined || rowOrigin(turn) !== origin) continue;
    newest = index;
    if (turn.status === "running") running = index;
  }
  const index = running >= 0 ? running : newest;
  const turn = turns[index];
  if (turn === undefined) return null;
  return { turn, index };
}

function maxEndedAt(rows: Row[]): number | null {
  let latest: number | null = null;
  for (const row of rows) {
    const ended = row.endedAt;
    if (ended === null) continue;
    if (latest === null || ended > latest) latest = ended;
  }
  return latest;
}

function startLabel(ms: number | null): string | null {
  if (ms === null) return null;
  const date = new Date(ms);
  if (Number.isNaN(date.getTime())) return null;
  const iso = date.toISOString();
  const time = timeOfDay(iso);
  if (time === "") return null;
  return isToday(date) ? time : `${dayLabel(iso, locale())} · ${time}`;
}

// The prefixes a title can offer for a shared heading: every ` · ` boundary
// with something on both sides. The shared heading is lifted only when every
// segment in the group offers the same prefix and the remaining names are
// non-empty and not all the same.
function sharedPrefix(entries: CodingEntry[]): { prefix: string; suffixes: string[] } | null {
  const firstEntry = entries[0];
  if (firstEntry === undefined || entries.length < 2) return null;
  const tool = firstEntry.tool;
  if (!entries.every((entry) => entry.tool === tool)) return null;
  const optionsOf = (entry: CodingEntry): Map<string, string> => {
    const options = new Map<string, string>();
    let from = 0;
    for (;;) {
      const boundary = entry.baseTitle.indexOf(" · ", from);
      if (boundary < 0) break;
      const prefix = entry.baseTitle.slice(0, boundary).trim();
      const suffix = entry.baseTitle.slice(boundary + 3).trim();
      if (prefix !== "" && suffix !== "" && !options.has(prefix)) options.set(prefix, suffix);
      from = boundary + 1;
    }
    return options;
  };
  const first = optionsOf(firstEntry);
  const shared = new Set<string>();
  for (const prefix of first.keys()) {
    if (entries.slice(1).every((entry) => optionsOf(entry).has(prefix))) shared.add(prefix);
  }
  const candidates = [...shared].sort((left, right) => right.length - left.length);
  for (const prefix of candidates) {
    const suffixes = entries.map((entry) => optionsOf(entry).get(prefix) ?? "");
    if (suffixes.every((suffix) => suffix !== "") && new Set(suffixes).size > 1) {
      return { prefix, suffixes };
    }
  }
  return null;
}

function applyDiscriminator(
  pending: CodingEntry[][],
  valueAt: (entry: CodingEntry) => string | null,
): CodingEntry[][] {
  const next: CodingEntry[][] = [];
  for (const group of pending) {
    if (group.length < 2) continue;
    const values = group.map(valueAt);
    const distinct = new Set(values.map((value) => (value === null ? "\u0000" : value)));
    if (distinct.size <= 1) {
      next.push(group);
      continue;
    }
    const split = new Map<string, CodingEntry[]>();
    for (let index = 0; index < group.length; index += 1) {
      const entry = group[index];
      if (entry === undefined) continue;
      const value = values[index] ?? null;
      if (value !== null) entry.title = `${entry.title} · ${value}`;
      const bucket = split.get(entry.title);
      if (bucket === undefined) split.set(entry.title, [entry]);
      else bucket.push(entry);
    }
    for (const bucket of split.values()) {
      if (bucket.length > 1) next.push(bucket);
    }
  }
  return next;
}

// Two conversations may share a work name. Add the first true difference the
// reader has — Bot, Computer, start time — and only then a stable ordinal
// ordered by the same start/key pair the directory already uses.
function disambiguate(entries: CodingEntry[]): void {
  const byTitle = new Map<string, CodingEntry[]>();
  for (const entry of entries) {
    const bucket = byTitle.get(entry.title);
    if (bucket === undefined) byTitle.set(entry.title, [entry]);
    else bucket.push(entry);
  }
  for (const bucket of byTitle.values()) {
    if (bucket.length < 2) continue;
    let pending: CodingEntry[][] = [bucket];
    pending = applyDiscriminator(pending, (entry) => entry.botName);
    pending = applyDiscriminator(pending, (entry) => entry.computerName);
    pending = applyDiscriminator(pending, (entry) => startLabel(entry.focusStartedAt));
    for (const group of pending) {
      const ordered = [...group].sort(
        (left, right) =>
          compareStart(left.startedAt, right.startedAt) || compareText(left.key, right.key),
      );
      ordered.forEach((entry, index) => {
        entry.title = `${entry.title} · ${index + 1}`;
      });
    }
  }
}

export function buildCodingDirectory(
  items: readonly BackgroundProcessItem[],
  options: CodingDirectoryOptions,
): CodingDirectory {
  // An empty scope value means "not scoped", the same as an absent one: a
  // Chat's main conversation has no Thread, and a Message scope always names
  // a real id.
  const threadScope = cleanText(options.thread) ?? null;
  const originScope = cleanText(options.originMessage) ?? null;
  const splitByTopic = options.group && threadScope === null && originScope === null;

  const topicCache = new Map<string, string | null>();
  const topicOf = (thread: string | null): string | null => {
    if (thread === null) return null;
    if (topicCache.has(thread)) return topicCache.get(thread) ?? null;
    const title = cleanText(options.topicTitle?.(thread));
    topicCache.set(thread, title);
    return title;
  };

  const rows: Row[] = [];
  for (let index = 0; index < items.length; index += 1) {
    const item = items[index];
    if (item === undefined || !hasReadableConversation(item)) continue;
    if (item.chat !== options.chat) continue;
    const thread = normalizedThread(item);
    if (threadScope !== null && thread !== threadScope) continue;
    const resolved = resolveCodingAgent(item);
    if (resolved === null) continue;
    rows.push(rowOf(item, resolved.kind, resolved.sessionId, index));
  }

  const details: CodingEntry[] = [];
  for (const chain of splitChains(rows)) {
    const first = chain[0];
    if (first === undefined) continue;
    const turns = chain.map((row) => row.item);
    const status: "running" | "ended" = chain.some((row) => row.item.status === "running")
      ? "running"
      : "ended";
    const running = chain.filter((row) => row.item.status === "running");
    const onlyRunning = running[0];
    let focusIndex =
      running.length === 1 && onlyRunning !== undefined
        ? chain.indexOf(onlyRunning)
        : chain.length - 1;
    if (originScope !== null) {
      const hit = pickOriginHit(turns, originScope);
      if (hit === null) continue;
      focusIndex = hit.index;
    }
    const focus = chain[focusIndex];
    if (focus === undefined) continue;
    const toolLabel = codingAgentLabel(first.kind);
    const threadTitle = topicOf(first.thread);
    const botName = cleanText(options.botName?.(first.item.bot));
    const computerName = cleanText(options.computerName?.(first.item.computer));
    const focusOriginMessage = focus.origin;

    let baseTitle = labelTitle(focus.item, toolLabel);
    if (baseTitle === null) {
      for (let index = chain.length - 1; index >= 0; index -= 1) {
        const row = chain[index];
        if (row === undefined) continue;
        const candidate = labelTitle(row.item, toolLabel);
        if (candidate !== null) {
          baseTitle = candidate;
          break;
        }
      }
    }
    if (baseTitle === null) baseTitle = threadTitle;
    if (baseTitle === null && focusOriginMessage !== null) {
      baseTitle = cleanText(options.messagePreview?.(focusOriginMessage));
    }
    if (baseTitle === null) baseTitle = toolLabel;

    const thread = first.thread;
    const entry: CodingEntry = {
      key: `conv\0${first.item.chat ?? ""}\0${thread ?? ""}\0${first.item.bot}\0${first.item.computer}\0${first.kind}\0${first.item.session_id}`,
      title: baseTitle,
      baseTitle,
      bot: first.item.bot,
      botName,
      tool: first.kind,
      toolLabel,
      computer: first.item.computer,
      computerName,
      chat: first.item.chat ?? "",
      thread,
      threadTitle,
      status,
      startedAt: first.startedAt,
      focusStartedAt: focus.startedAt,
      endedAt: status === "ended" ? maxEndedAt(chain) : null,
      turns,
      focusTurnId: focus.item.session_id,
      focusIndex,
      focusOriginMessage,
      canStop: focus.item.status === "running" && focus.item.can_stop === true,
    };
    details.push(entry);
  }

  const activeDraft: CodingEntry[] = [];
  const endedDraft: CodingEntry[] = [];
  for (const entry of details) {
    if (entry.status === "running") activeDraft.push(entry);
    else endedDraft.push(entry);
  }

  const active: CodingEntry[] = [];
  const groups: CodingGroup[] = [];
  if (splitByTopic) {
    const byThread = new Map<string, GroupDraft>();
    for (const entry of activeDraft) {
      const key = entry.thread ?? "";
      let draft = byThread.get(key);
      if (draft === undefined) {
        draft = {
          key,
          thread: entry.thread,
          title: entry.thread === null ? t("chat.coding.groupFallback") : null,
          entries: [],
        };
        if (entry.thread !== null) {
          draft.title = topicOf(entry.thread) ?? t("chat.coding.topicFallback");
        }
        byThread.set(key, draft);
      }
      draft.entries.push(entry);
    }
    const drafts = [...byThread.values()];
    const order = options.threadOrder ?? [];
    const position = (draft: GroupDraft): number | null => {
      if (draft.thread === null) return null;
      const index = order.indexOf(draft.thread);
      return index >= 0 ? index : null;
    };
    for (const draft of drafts) {
      draft.entries.sort(
        (left, right) =>
          compareStart(left.startedAt, right.startedAt) || compareText(left.key, right.key),
      );
    }
    drafts.sort((left, right) => {
      const leftPosition = position(left);
      const rightPosition = position(right);
      if (leftPosition !== null || rightPosition !== null) {
        if (leftPosition === null) return 1;
        if (rightPosition === null) return -1;
        if (leftPosition !== rightPosition) return leftPosition - rightPosition;
      }
      const leftStart = left.entries[0]?.startedAt ?? null;
      const rightStart = right.entries[0]?.startedAt ?? null;
      return compareStart(leftStart, rightStart) || compareText(left.key, right.key);
    });
    for (const draft of drafts) {
      const group: CodingGroup = {
        key: draft.key,
        title: draft.title,
        commonTitle: null,
        entries: draft.entries,
      };
      applyCommonTitle(group);
      groups.push(group);
      active.push(...group.entries);
    }
  } else if (activeDraft.length > 0) {
    activeDraft.sort(
      (left, right) =>
        compareStart(left.startedAt, right.startedAt) || compareText(left.key, right.key),
    );
    const group: CodingGroup = { key: "", title: null, commonTitle: null, entries: activeDraft };
    applyCommonTitle(group);
    groups.push(group);
    active.push(...group.entries);
  }

  endedDraft.sort((left, right) => {
    if (left.endedAt === null || right.endedAt === null) {
      if (left.endedAt !== null) return -1;
      if (right.endedAt !== null) return 1;
      return compareText(left.key, right.key);
    }
    if (left.endedAt !== right.endedAt) return right.endedAt - left.endedAt;
    return compareText(left.key, right.key);
  });
  const ended = endedDraft;
  const entries = [...active, ...ended];

  // Titles are settled over the whole directory, not per section: a history
  // row and a running row with the same work name must still tell apart.
  disambiguate(entries);

  const byOrigin = new Map<string, CodingMessageHit[]>();
  for (const entry of entries) {
    const seen = new Set<string>();
    for (const turn of entry.turns) {
      const origin = rowOrigin(turn);
      if (origin === null || seen.has(origin)) continue;
      seen.add(origin);
      const hit = pickOriginHit(entry.turns, origin);
      if (hit === null) continue;
      const list = byOrigin.get(origin);
      const messageHit: CodingMessageHit = { entry, focusTurnId: hit.turn.session_id };
      if (list === undefined) byOrigin.set(origin, [messageHit]);
      else list.push(messageHit);
    }
  }

  const byThread = new Map<string, CodingEntry[]>();
  for (const entry of entries) {
    if (entry.thread === null) continue;
    const list = byThread.get(entry.thread);
    if (list === undefined) byThread.set(entry.thread, [entry]);
    else list.push(entry);
  }
  const byKey = new Map<string, CodingEntry>();
  for (const entry of entries) byKey.set(entry.key, entry);

  return {
    scope: { chat: options.chat, thread: threadScope, originMessage: originScope },
    entries,
    active,
    ended,
    groups,
    commonTitle: splitByTopic ? null : (groups[0]?.commonTitle ?? null),
    originTitle: originScope !== null ? cleanText(options.messagePreview?.(originScope)) : null,
    historyOpenByDefault:
      ended.length > 0 && (active.length === 0 || threadScope !== null || originScope !== null),
    byOrigin,
    byThread,
    byKey,
    title: active.length > 0 ? "coding.directory" : "coding.recent",
  };
}

function applyCommonTitle(group: CodingGroup): void {
  const shared = sharedPrefix(group.entries);
  const firstEntry = group.entries[0];
  if (shared === null || firstEntry === undefined) return;
  group.commonTitle = `${shared.prefix} · ${firstEntry.toolLabel}`;
  group.entries.forEach((entry, index) => {
    const suffix = shared.suffixes[index];
    if (suffix === undefined) return;
    entry.baseTitle = suffix;
    entry.title = suffix;
  });
}
