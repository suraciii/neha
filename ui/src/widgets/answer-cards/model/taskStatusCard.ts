// Strict parsers, v5 state derivation, ordering, and visibility rules for the
// three Task Status Card layouts (`task_ref`, `task_list`, `task_detail`).

import type {
  Card,
  LiveActivity,
  TaskState,
  TaskStatusEntryHydration,
  TaskStatusTargetKind,
  TaskStatusWaitPointer,
} from "@/shared/api";
import { currentLocale, locale, type MessageKey, t } from "@/shared/i18n";
import {
  classifyWidgetLink,
  isReadableEntityLabel,
  parseEntityLink,
  TASK_STATES,
  taskStalledAge,
} from "@/shared/lib/domain";
import { dayLabel, effectiveTimeZone, timeOfDay, zonedDayNumber } from "@/shared/lib/format";

export const TASK_REF_CARD_KIND = "task_ref";
export const TASK_LIST_CARD_KIND = "task_list";
export const TASK_DETAIL_CARD_KIND = "task_detail";

export const MAX_TASK_LIST_TITLE_CHARS = 60;
export const MAX_TASK_LIST_ITEMS = 20;
export const MAX_TASK_STATUS_NOTE_CHARS = 80;
export const MAX_TASK_DETAIL_ITEM_CHARS = 50;
export const MAX_TASK_DETAIL_FAILURE_REASON_CHARS = 80;
export const MAX_TASK_DETAIL_LINK_LABEL_CHARS = 24;
export const MAX_TASK_DETAIL_LINK_URL_CHARS = 2048;
export const MAX_TASK_DETAIL_COMPLETED = 8;
export const MAX_TASK_DETAIL_NEXT_STEPS = 2;
export const TASK_STATUS_STALE_MS = 10 * 60 * 1000;
export const TASK_LIST_ALL_VISIBLE = 6;
export const TASK_LIST_FOLD_VISIBLE = 4;
export const TASK_DETAIL_ALL_VISIBLE = 4;
export const TASK_DETAIL_FOLD_VISIBLE = 3;
export const TASK_SUMMARY_ALL_VISIBLE = 6;
export const TASK_SUMMARY_FOLD_VISIBLE = 5;
export const TASK_SUMMARY_URGENT_CAP = 8;
export const TASK_SUMMARY_DONE_VISIBLE = 2;

const MAX_TITLE_CHARS = 120;
const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;
const BARE_MENTION = /^@[^\s@]+$/;
// biome-ignore lint/suspicious/noControlCharactersInRegex: rejecting control chars is this check's purpose.
const CONTROL = /[\u0000-\u001F\u007F-\u009F]/;
// Reject bidi overrides/isolates, line/paragraph separators, and invisible
// zero-width characters, mirroring the Rust Card text rule.
const INVISIBLE = /[\u061C\u200B\u200E\u200F\u2028\u2029\u202A-\u202E\u2060-\u206F\uFEFF]/;
const LIVE_TEXT_STRIP =
  // biome-ignore lint/suspicious/noControlCharactersInRegex: stripping control/bidi characters is this expression's purpose.
  /[\u0000-\u001F\u007F-\u009F\u061C\u200B-\u200F\u2028\u2029\u202A-\u202E\u2060-\u206F\uFEFF]/g;

/** Strips control/bidi characters and bounds live card text to the server limit. */
export function sanitizeTaskStatusText(raw: string, maxChars = 80): string {
  const cleaned = raw.replace(LIVE_TEXT_STRIP, "").trim();
  return Array.from(cleaned).slice(0, maxChars).join("");
}

export interface TaskListCardItem {
  kind: "task" | "thread";
  task?: string;
  group: string;
  thread: string;
  title: string;
  state?: TaskState;
  note?: string;
  note_state?: TaskState;
}

export interface TaskListCardInput {
  title: string;
  items: TaskListCardItem[];
  preserve_order: boolean;
  summary_bar?: boolean;
  total_count?: number;
}

export interface TaskDetailLink {
  label: string;
  url: string;
}

export interface TaskDetailCompletedItem {
  text: string;
  link?: TaskDetailLink;
}

export type TaskDetailNextStepOwner = "user" | "bot" | "external";

export interface TaskDetailNextStep {
  owner: TaskDetailNextStepOwner;
  text: string;
  link?: TaskDetailLink;
}

export interface TaskDetailFailure {
  reason: string;
  link?: TaskDetailLink;
}

export interface TaskDetailCardInput {
  task: string;
  group: string;
  thread: string;
  state: TaskState;
  completed: TaskDetailCompletedItem[];
  next_steps: TaskDetailNextStep[];
  failure?: TaskDetailFailure;
}

export type TaskStatusLayout = "compact" | "list" | "detail";
export type TaskStatusTone = "warning" | "danger" | "success" | "neutral";
export type TaskStatusIconName =
  "dot" | "alert" | "hash" | "clock" | "play" | "edit" | "check" | "minus";

export interface TaskStatusDerived {
  stateKey: MessageKey;
  params: Record<string, string | number>;
  icon: TaskStatusIconName;
  tone: TaskStatusTone;
  sortRank: number;
}

function isBareCard(card: Card): boolean {
  return (
    card.file == null &&
    card.result == null &&
    card.csp == null &&
    card.server == null &&
    card.question == null &&
    (card.permissions == null || card.permissions.length === 0)
  );
}

/** Whether a `task_list` Card carries an explicit empty item array. */
export function taskListCardHasEmptyItems(card: Card): boolean {
  if (card.kind !== TASK_LIST_CARD_KIND) return false;
  const input = asObject(card.input);
  const items = input?.items;
  return Array.isArray(items) && items.length === 0;
}

function asObject(value: unknown): Record<string, unknown> | null {
  return value !== null && typeof value === "object" && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : null;
}

function hasNull(value: unknown): boolean {
  if (value === null) return true;
  if (Array.isArray(value)) return value.some(hasNull);
  const object = asObject(value);
  return object !== null && Object.values(object).some(hasNull);
}

function hasOnlyKeys(object: Record<string, unknown>, allowed: readonly string[]): boolean {
  return Object.keys(object).every((key) => allowed.includes(key));
}

function isTaskState(value: unknown): value is TaskState {
  return typeof value === "string" && (TASK_STATES as readonly string[]).includes(value);
}

function singleLine(value: unknown, max: number): string | null {
  if (typeof value !== "string" || CONTROL.test(value) || INVISIBLE.test(value)) return null;
  const trimmed = value.trim();
  if (trimmed === "" || Array.from(trimmed).length > max) return null;
  return trimmed;
}

function uuid(value: unknown): string | null {
  if (typeof value !== "string") return null;
  const trimmed = value.trim();
  return UUID.test(trimmed) ? trimmed : null;
}

function taskTitle(value: unknown, allowMention: boolean): string | null {
  const title = singleLine(value, MAX_TITLE_CHARS);
  if (title === null) return null;
  if (!allowMention && BARE_MENTION.test(title)) return null;
  return title;
}

function parseLink(value: unknown): TaskDetailLink | undefined | null {
  if (value === undefined) return undefined;
  const object = asObject(value);
  if (!object || !hasOnlyKeys(object, ["label", "url"])) return null;
  const label = singleLine(object.label, MAX_TASK_DETAIL_LINK_LABEL_CHARS);
  if (label === null || label.startsWith("neha:") || UUID.test(label)) return null;
  if (!isReadableEntityLabel(label)) return null;
  const rawUrl = object.url;
  if (
    typeof rawUrl !== "string" ||
    rawUrl === "" ||
    Array.from(rawUrl).length > MAX_TASK_DETAIL_LINK_URL_CHARS ||
    CONTROL.test(rawUrl) ||
    INVISIBLE.test(rawUrl) ||
    /\s/.test(rawUrl)
  ) {
    return null;
  }
  if (rawUrl.startsWith("neha:")) {
    if (parseEntityLink(rawUrl) === null) return null;
  } else {
    const classified = classifyWidgetLink(rawUrl);
    if (classified.kind !== "external" || !isAllowedExternalTaskLink(rawUrl)) return null;
  }
  return { label, url: rawUrl };
}

function isAllowedExternalTaskLink(raw: string): boolean {
  const https = raw.slice(0, 8).toLowerCase() === "https://";
  const http = raw.slice(0, 7).toLowerCase() === "http://";
  if (!https && !http) return false;
  const afterScheme = raw.slice(https ? 8 : 7);
  const end = afterScheme.search(/[/?#]/);
  const authority = end === -1 ? afterScheme : afterScheme.slice(0, end);
  if (authority === "" || authority.includes("@") || authority.includes("\\")) return false;
  if (!http) return true;
  const host = authority.startsWith("[")
    ? (() => {
        const close = authority.indexOf("]");
        return close === -1 ? null : authority.slice(0, close + 1);
      })()
    : (authority.split(":")[0] ?? "");
  return host !== null && /^(?:localhost|127\.0\.0\.1|\[::1\])$/i.test(host);
}

function parseLinkField(
  object: Record<string, unknown>,
  key: string,
): { ok: true; link?: TaskDetailLink } | { ok: false } {
  const link = parseLink(object[key]);
  if (link === null) return { ok: false };
  return { ok: true, link };
}

function parseCompletedItem(value: unknown): TaskDetailCompletedItem | null {
  const object = asObject(value);
  if (!object || !hasOnlyKeys(object, ["text", "link"])) return null;
  const text = singleLine(object.text, MAX_TASK_DETAIL_ITEM_CHARS);
  if (text === null) return null;
  const link = parseLinkField(object, "link");
  if (!link.ok) return null;
  return link.link ? { text, link: link.link } : { text };
}

function parseNextStep(value: unknown): TaskDetailNextStep | null {
  const object = asObject(value);
  if (!object || !hasOnlyKeys(object, ["owner", "text", "link"])) return null;
  if (object.owner !== "user" && object.owner !== "bot" && object.owner !== "external") {
    return null;
  }
  const text = singleLine(object.text, MAX_TASK_DETAIL_ITEM_CHARS);
  if (text === null) return null;
  const link = parseLinkField(object, "link");
  if (!link.ok) return null;
  if (object.owner === "bot" && link.link !== undefined) return null;
  return link.link ? { owner: object.owner, text, link: link.link } : { owner: object.owner, text };
}

function parseFailure(value: unknown): TaskDetailFailure | undefined | null {
  if (value === undefined) return undefined;
  const object = asObject(value);
  if (!object || !hasOnlyKeys(object, ["reason", "link"])) return null;
  const reason = singleLine(object.reason, MAX_TASK_DETAIL_FAILURE_REASON_CHARS);
  if (reason === null) return null;
  const link = parseLinkField(object, "link");
  if (!link.ok) return null;
  return link.link ? { reason, link: link.link } : { reason };
}

/**
 * Strictly parses a `task_list` Card input. A single item is accepted because
 * the server may prune unreadable entries from a persisted list at read time;
 * a hidden list with zero items is handled by the renderer before parsing.
 */
export function parseTaskListCardInput(card: Card): TaskListCardInput | null {
  if (card.kind !== TASK_LIST_CARD_KIND || !isBareCard(card)) return null;
  const input = asObject(card.input);
  if (!input || hasNull(input)) return null;
  if (!hasOnlyKeys(input, ["title", "items", "preserve_order", "total_count", "summary_bar"])) {
    return null;
  }
  const title = singleLine(input.title, MAX_TASK_LIST_TITLE_CHARS);
  if (title === null) return null;
  if (!Array.isArray(input.items)) return null;
  if (input.items.length < 1 || input.items.length > MAX_TASK_LIST_ITEMS) return null;
  const items: TaskListCardItem[] = [];
  const seen = new Set<string>();
  for (const raw of input.items) {
    const object = asObject(raw);
    if (!object || hasNull(object)) return null;
    if (
      !hasOnlyKeys(object, [
        "kind",
        "task",
        "group",
        "thread",
        "title",
        "state",
        "note",
        "note_state",
      ])
    ) {
      return null;
    }
    if (object.kind !== "task" && object.kind !== "thread") return null;
    const group = uuid(object.group);
    const thread = uuid(object.thread);
    if (group === null || thread === null) return null;
    const itemTitle = taskTitle(object.title, object.kind === "thread");
    if (itemTitle === null) return null;
    let note: string | undefined;
    if (object.note !== undefined) {
      const parsed = singleLine(object.note, MAX_TASK_STATUS_NOTE_CHARS);
      if (parsed === null) return null;
      note = parsed;
    }
    if (object.kind === "task") {
      const task = uuid(object.task);
      if (task === null || !isTaskState(object.state)) return null;
      if (object.note_state !== undefined) {
        if (!isTaskState(object.note_state) || note === undefined) return null;
      } else if (note !== undefined) {
        return null;
      }
      const key = `task:${task}`;
      if (seen.has(key)) return null;
      seen.add(key);
      items.push({
        kind: "task",
        task,
        group,
        thread,
        title: itemTitle,
        state: object.state,
        ...(note !== undefined ? { note } : {}),
        ...(object.note_state !== undefined ? { note_state: object.note_state } : {}),
      });
    } else {
      if (
        object.task !== undefined ||
        object.state !== undefined ||
        object.note_state !== undefined
      ) {
        return null;
      }
      const key = `thread:${thread}`;
      if (seen.has(key)) return null;
      seen.add(key);
      items.push({
        kind: "thread",
        group,
        thread,
        title: itemTitle,
        ...(note !== undefined ? { note } : {}),
      });
    }
  }
  let preserve_order = false;
  if (input.preserve_order !== undefined) {
    if (typeof input.preserve_order !== "boolean") return null;
    preserve_order = input.preserve_order;
  }
  let total_count: number | undefined;
  if (input.total_count !== undefined) {
    if (
      typeof input.total_count !== "number" ||
      !Number.isInteger(input.total_count) ||
      input.total_count <= items.length ||
      input.total_count > 10000
    ) {
      return null;
    }
    total_count = input.total_count;
  }
  let summary_bar = false;
  if (input.summary_bar !== undefined) {
    if (typeof input.summary_bar !== "boolean") return null;
    summary_bar = input.summary_bar;
  }
  return {
    title,
    items,
    preserve_order,
    ...(summary_bar ? { summary_bar: true } : {}),
    ...(total_count !== undefined ? { total_count } : {}),
  };
}

/** Strictly parses a `task_detail` Card input. */
export function parseTaskDetailCardInput(card: Card): TaskDetailCardInput | null {
  if (card.kind !== TASK_DETAIL_CARD_KIND || !isBareCard(card)) return null;
  const input = asObject(card.input);
  if (!input || hasNull(input)) return null;
  if (
    !hasOnlyKeys(input, ["task", "group", "thread", "state", "completed", "next_steps", "failure"])
  ) {
    return null;
  }
  const task = uuid(input.task);
  const group = uuid(input.group);
  const thread = uuid(input.thread);
  if (task === null || group === null || thread === null) return null;
  if (
    input.state !== "in_progress" &&
    input.state !== "claimed" &&
    input.state !== "blocked" &&
    input.state !== "failed" &&
    input.state !== "completed"
  ) {
    return null;
  }
  const state = input.state;
  const completedRaw = input.completed === undefined ? [] : input.completed;
  if (!Array.isArray(completedRaw) || completedRaw.length > MAX_TASK_DETAIL_COMPLETED) return null;
  const completed: TaskDetailCompletedItem[] = [];
  for (const raw of completedRaw) {
    const item = parseCompletedItem(raw);
    if (item === null) return null;
    completed.push(item);
  }
  const nextRaw = input.next_steps === undefined ? [] : input.next_steps;
  if (!Array.isArray(nextRaw) || nextRaw.length > MAX_TASK_DETAIL_NEXT_STEPS) return null;
  const next_steps: TaskDetailNextStep[] = [];
  for (const raw of nextRaw) {
    const step = parseNextStep(raw);
    if (step === null) return null;
    next_steps.push(step);
  }
  const failure = parseFailure(input.failure);
  if (failure === null) return null;
  if (completed.length + next_steps.length < 2 && failure === undefined) return null;
  if (state === "completed" && (next_steps.length > 0 || failure !== undefined)) return null;
  if (state === "failed" && failure === undefined) return null;
  if (state === "blocked" && next_steps.some((step) => step.owner === "bot")) return null;
  return {
    task,
    group,
    thread,
    state,
    completed,
    next_steps,
    ...(failure !== undefined ? { failure } : {}),
  };
}

/**
 * Derives the v5 eight-state presentation of one hydrated Task Status entry.
 */
export function deriveTaskStatusPresentation(
  entry: TaskStatusEntryHydration,
  layout: TaskStatusLayout,
  nowMs: number = Date.now(),
): TaskStatusDerived {
  const state = entry.state;
  const waiting = entry.activity === "waiting";
  // A summon never revives a terminal Task: the backend drops those when it
  // scans, and "needs you · archived" would contradict itself.
  const summoned = entry.has_active_summon === true && !isTerminalTaskState(state);
  if ((layout !== "detail" && waiting) || state === "blocked" || summoned) {
    return {
      stateKey: "taskStatus.state.needsYou",
      params: {},
      icon: "dot",
      tone: "warning",
      sortRank: 0,
    };
  }
  if (state === "failed") {
    return {
      stateKey: "taskStatus.state.failed",
      params: {},
      icon: "alert",
      tone: "danger",
      sortRank: 1,
    };
  }
  if (
    layout === "list" &&
    entry.kind === "thread" &&
    entry.no_replies_yet === true &&
    entry.activity !== "running"
  ) {
    const last = entry.last_activity === undefined ? NaN : Date.parse(entry.last_activity);
    const relativeAt = Number.isFinite(last)
      ? new Date(Math.min(last, nowMs - 60_000)).toISOString()
      : entry.last_activity;
    const time = taskStalledAge(relativeAt, nowMs, locale());
    return time !== ""
      ? {
          stateKey: "taskStatus.thread.noRepliesAt",
          params: { time },
          icon: "hash",
          tone: "neutral",
          sortRank: 2,
        }
      : {
          stateKey: "taskStatus.thread.noReplies",
          params: {},
          icon: "hash",
          tone: "neutral",
          sortRank: 2,
        };
  }
  if (layout !== "detail" && (state === "claimed" || state === "in_progress")) {
    const nextWake = entry.next_wake_at === undefined ? NaN : Date.parse(entry.next_wake_at);
    const hasUnexpiredWake = Number.isFinite(nextWake) && nextWake > nowMs;
    if (entry.activity === "idle" && entry.last_activity !== undefined && !hasUnexpiredWake) {
      const last = Date.parse(entry.last_activity);
      if (Number.isFinite(last) && nowMs - last >= TASK_STATUS_STALE_MS) {
        const time = taskStalledAge(entry.last_activity, nowMs, locale());
        if (time !== "") {
          return {
            stateKey: "taskStatus.state.notRunningAt",
            params: { time },
            icon: "clock",
            tone: "neutral",
            sortRank: 3,
          };
        }
      }
    }
  }
  if (entry.activity === "running") {
    return {
      stateKey: "taskStatus.state.working",
      params: {},
      icon: "play",
      tone: "neutral",
      sortRank: 4,
    };
  }
  if (state === "claimed" || state === "in_progress") {
    return {
      stateKey: "taskStatus.state.inProgress",
      params: {},
      icon: "clock",
      tone: "neutral",
      sortRank: 5,
    };
  }
  if (state === "waiting") {
    const title = entry.waiting_on_title?.trim() ?? "";
    const count = entry.waiting_on_count ?? 1;
    if (title !== "") {
      return count > 1
        ? {
            stateKey: "taskStatus.state.waitingMany",
            params: {
              title,
              // zh counts the whole waiting set ("等 2 项"); en counts the
              // additional prerequisites ("and 1 more"), matching the channel
              // plain-text formatter.
              count: currentLocale() === "zh-CN" ? count : Math.max(1, count - 1),
            },
            icon: "clock",
            tone: "neutral",
            sortRank: 6,
          }
        : {
            stateKey: "taskStatus.state.waitingOne",
            params: { title },
            icon: "clock",
            tone: "neutral",
            sortRank: 6,
          };
    }
    return {
      stateKey: "taskStatus.state.waiting",
      params: {},
      icon: "clock",
      tone: "neutral",
      sortRank: 6,
    };
  }
  if (state === "ready") {
    return {
      stateKey: "taskStatus.state.ready",
      params: {},
      icon: "clock",
      tone: "neutral",
      sortRank: 7,
    };
  }
  if (state === "draft") {
    return {
      stateKey: "taskStatus.state.draft",
      params: {},
      icon: "edit",
      tone: "neutral",
      sortRank: 8,
    };
  }
  if (state === "completed") {
    return {
      stateKey: "taskStatus.state.completed",
      params: {},
      icon: "check",
      tone: "success",
      sortRank: 9,
    };
  }
  if (state === "canceled") {
    return {
      stateKey: "taskStatus.state.canceled",
      params: {},
      icon: "minus",
      tone: "neutral",
      sortRank: 10,
    };
  }
  return {
    stateKey: "taskStatus.state.inProgress",
    params: {},
    icon: "clock",
    tone: "neutral",
    sortRank: 5,
  };
}

/** Sorts hydrated list rows by urgency, preserving order on ties or request. */
export function sortTaskStatusListItems<T extends { entry: TaskStatusEntryHydration }>(
  rows: readonly T[],
  options: { preserveOrder?: boolean; nowMs?: number } = {},
): T[] {
  if (options.preserveOrder === true) return [...rows];
  const nowMs = options.nowMs ?? Date.now();
  return rows
    .map((row, index) => ({
      row,
      index,
      rank: deriveTaskStatusPresentation(row.entry, "list", nowMs).sortRank,
    }))
    .sort((left, right) => left.rank - right.rank || left.index - right.index)
    .map((item) => item.row);
}

export interface AssigneeVisibilityInput {
  layout: TaskStatusLayout;
  entry: TaskStatusEntryHydration;
  currentChatBotId?: string | null;
  groupBotCount?: number;
  sameGroupAssigneeIds?: readonly string[];
}

/** Whether a Task lifecycle state is terminal. */
export function isTerminalTaskState(state: TaskState | undefined | null): boolean {
  return state === "completed" || state === "failed" || state === "canceled";
}

/** Whether a hydrated row should show the weak archived marker. */
export function shouldShowArchivedTag(entry: TaskStatusEntryHydration): boolean {
  return entry.archived === true && isTerminalTaskState(entry.state);
}

/** The three v5 assignee disambiguation rules. */
export function shouldShowAssignee(input: AssigneeVisibilityInput): boolean {
  const { entry, layout } = input;
  if (isTerminalTaskState(entry.state)) {
    return false;
  }
  const assignee = entry.assignee_id;
  if (!assignee) return false;
  const botCount = input.groupBotCount ?? entry.group_bot_count;
  if (layout === "detail") return false;
  if (layout === "list") {
    if (botCount <= 1) return false;
    const ids = new Set(
      (input.sameGroupAssigneeIds ?? [assignee]).filter((id): id is string => Boolean(id)),
    );
    return ids.size >= 2;
  }
  if (!input.currentChatBotId) return botCount > 1;
  return assignee !== input.currentChatBotId || botCount > 1;
}

export interface TaskStatusReasonSnapshot {
  note?: string;
  note_state?: TaskState;
  state?: TaskState;
}

/**
 * Resolves the single-slot secondary line: pending wait summary first, then
 * authoritative state reason, then an unexpired note.
 */
export function resolveTaskStatusRowReason(
  entry: TaskStatusEntryHydration,
  snapshot: TaskStatusReasonSnapshot = {},
): string | null {
  const wait = entry.active_wait?.summary?.trim() ?? "";
  if (wait !== "") return wait;
  const reason = entry.state_reason?.trim() ?? "";
  if (reason !== "") return reason;
  const note = snapshot.note?.trim() ?? "";
  if (note === "") return null;
  if (entry.kind === "thread") return note;
  if (entry.activity === "running" || snapshot.note_state === undefined) return null;
  return snapshot.note_state === entry.state ? note : null;
}

export function listVisibleCount(total: number, expanded: boolean): number {
  if (expanded) return total;
  return total <= TASK_LIST_ALL_VISIBLE ? total : TASK_LIST_FOLD_VISIBLE;
}

export function detailCompletedVisibleCount(total: number, expanded: boolean): number {
  if (expanded) return total;
  return total <= TASK_DETAIL_ALL_VISIBLE ? total : TASK_DETAIL_FOLD_VISIBLE;
}

export type TaskSummaryBucket = "needs_you" | "failed" | "in_progress" | "backlog" | "completed";

export const TASK_SUMMARY_BUCKET_ORDER: readonly TaskSummaryBucket[] = [
  "needs_you",
  "failed",
  "in_progress",
  "backlog",
  "completed",
];

/**
 * Maps one hydrated row to its summary bucket using the derived v5 state key,
 * never a translated word. Draft and canceled rows belong to no bucket.
 */
export function taskSummaryBucket(
  entry: TaskStatusEntryHydration,
  nowMs: number = Date.now(),
): TaskSummaryBucket | null {
  const derived = deriveTaskStatusPresentation(entry, "list", nowMs);
  switch (derived.stateKey) {
    case "taskStatus.state.needsYou":
      return "needs_you";
    case "taskStatus.state.failed":
      return "failed";
    case "taskStatus.state.working":
    case "taskStatus.state.inProgress":
    case "taskStatus.state.notRunningAt":
    case "taskStatus.thread.noReplies":
    case "taskStatus.thread.noRepliesAt":
      return "in_progress";
    case "taskStatus.state.waiting":
    case "taskStatus.state.waitingOne":
    case "taskStatus.state.waitingMany":
    case "taskStatus.state.ready":
      return "backlog";
    case "taskStatus.state.completed":
      return "completed";
    case "taskStatus.state.draft":
    case "taskStatus.state.canceled":
      return null;
    default:
      return "in_progress";
  }
}

/** Whether one hydrated row is a draft, which sits outside the five buckets. */
export function isTaskSummaryDraft(
  entry: TaskStatusEntryHydration,
  nowMs: number = Date.now(),
): boolean {
  return deriveTaskStatusPresentation(entry, "list", nowMs).stateKey === "taskStatus.state.draft";
}

/**
 * The summary sort rank: needs you, failed, working, in progress, not running,
 * no replies, waiting, ready, draft, completed, canceled. Plain lists keep the
 * PR #1834 ranks; only `summary_bar` uses these.
 */
export function taskSummarySortRank(
  entry: TaskStatusEntryHydration,
  nowMs: number = Date.now(),
): number {
  const derived = deriveTaskStatusPresentation(entry, "list", nowMs);
  switch (derived.stateKey) {
    case "taskStatus.state.needsYou":
      return 0;
    case "taskStatus.state.failed":
      return 1;
    case "taskStatus.state.working":
      return 2;
    case "taskStatus.state.inProgress":
      return 3;
    case "taskStatus.state.notRunningAt":
      return 4;
    case "taskStatus.thread.noReplies":
    case "taskStatus.thread.noRepliesAt":
      return 5;
    case "taskStatus.state.waiting":
    case "taskStatus.state.waitingOne":
    case "taskStatus.state.waitingMany":
      return 6;
    case "taskStatus.state.ready":
      return 7;
    case "taskStatus.state.draft":
      return 8;
    case "taskStatus.state.completed":
      return 9;
    case "taskStatus.state.canceled":
      return 10;
    default:
      return 3;
  }
}

/** Stable summary ordering; ties keep the persisted item order. */
export function sortTaskSummaryItems<T extends { entry: TaskStatusEntryHydration }>(
  rows: readonly T[],
  options: { nowMs?: number } = {},
): T[] {
  const nowMs = options.nowMs ?? Date.now();
  return rows
    .map((row, index) => ({
      row,
      index,
      rank: taskSummarySortRank(row.entry, nowMs),
    }))
    .sort((left, right) => left.rank - right.rank || left.index - right.index)
    .map((item) => item.row);
}

export function taskSummaryCounts(
  rows: readonly { entry: TaskStatusEntryHydration }[],
  nowMs: number = Date.now(),
): Record<TaskSummaryBucket, number> {
  const counts: Record<TaskSummaryBucket, number> = {
    needs_you: 0,
    failed: 0,
    in_progress: 0,
    backlog: 0,
    completed: 0,
  };
  for (const row of rows) {
    const bucket = taskSummaryBucket(row.entry, nowMs);
    if (bucket !== null) counts[bucket] += 1;
  }
  return counts;
}

export interface TaskSummaryProjection<T> {
  counts: Record<TaskSummaryBucket, number>;
  urgent: number;
  drafts: T[];
  visible: T[];
  visibleDrafts: T[];
  size: number;
  more: number;
  showDrafts: boolean;
  selected: TaskSummaryBucket | null;
}

/**
 * Projects the summary overview or one selected bucket. `待开始` stays out of
 * the overview while any of the first three buckets is non-zero; drafts are
 * split out of the five buckets and appear after `待开始` (or in the overview
 * when `待开始` is not hidden).
 */
export function projectTaskSummary<T extends { entry: TaskStatusEntryHydration }>(
  rows: readonly T[],
  options: { bucket: TaskSummaryBucket | null; expanded: boolean; nowMs?: number },
): TaskSummaryProjection<T> {
  const nowMs = options.nowMs ?? Date.now();
  const sorted = sortTaskSummaryItems(rows, { nowMs });
  const counts = taskSummaryCounts(sorted, nowMs);
  const urgent = counts.needs_you + counts.failed;
  const hideTodo = urgent + counts.in_progress > 0;
  const drafts = sorted.filter((row) => isTaskSummaryDraft(row.entry, nowMs));
  const requested = options.bucket;
  const selected = requested !== null && counts[requested] > 0 ? requested : null;
  const eligible = selected
    ? sorted.filter((row) => taskSummaryBucket(row.entry, nowMs) === selected)
    : sorted.filter((row) => {
        const bucket = taskSummaryBucket(row.entry, nowMs);
        return bucket !== null && (!hideTodo || bucket !== "backlog");
      });
  let visibleCount = eligible.length;
  if (selected === null && visibleCount > TASK_SUMMARY_ALL_VISIBLE) {
    visibleCount = Math.min(TASK_SUMMARY_URGENT_CAP, Math.max(TASK_SUMMARY_FOLD_VISIBLE, urgent));
  }
  if (selected === null) {
    visibleCount = Math.min(
      visibleCount,
      eligible.length - counts.completed + TASK_SUMMARY_DONE_VISIBLE,
    );
  }
  const showDrafts =
    selected === "backlog" || (selected === null && (counts.backlog === 0 || !hideTodo));
  return {
    counts,
    urgent,
    drafts,
    visible: options.expanded ? eligible : eligible.slice(0, visibleCount),
    visibleDrafts: showDrafts ? drafts : [],
    size: eligible.length,
    more: eligible.length - visibleCount,
    showDrafts,
    selected,
  };
}

/**
 * Formats a completed Task's `last_activity` as a calendar day plus time
 * ("Today 08:12", "Yesterday 21:40") using the shared calendar-day helpers;
 * older days fall back to `dayLabel`.
 */
export function taskCompletedTimeLabel(
  value: string | undefined,
  now: Date = new Date(),
  tz: string = effectiveTimeZone(),
): string {
  if (!value) return "";
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) return "";
  const time = timeOfDay(value, tz);
  if (time === "") return "";
  const day = zonedDayNumber(date, tz);
  const today = zonedDayNumber(now, tz);
  if (!Number.isFinite(day) || !Number.isFinite(today)) return "";
  if (day === today) return `${t("format.today")} ${time}`;
  if (day === today - 1) return `${t("chat.date.yesterday")} ${time}`;
  const label = dayLabel(value, locale(), tz);
  return label === "" ? "" : `${label} ${time}`;
}

export function shouldShowListFooter(totalCount: number | undefined, itemCount: number): boolean {
  return totalCount !== undefined && totalCount > itemCount;
}

/** Builds a snapshot-only hydration entry for an offline Task ref Card. */
export function fallbackTaskRefEntry(reference: {
  task: string;
  group: string;
  thread: string;
  title: string;
  state: TaskState;
}): TaskStatusEntryHydration {
  return {
    kind: "task",
    task: reference.task,
    group: reference.group,
    thread: reference.thread,
    title: reference.title,
    group_name: "",
    group_bot_count: 0,
    state: reference.state,
    activity: "idle",
  };
}

/** Builds a snapshot-only hydration entry for an offline list item. */
export function fallbackListItemEntry(item: TaskListCardItem): TaskStatusEntryHydration {
  const kind: TaskStatusTargetKind = item.kind;
  return {
    kind,
    ...(item.kind === "task" && item.task ? { task: item.task } : {}),
    group: item.group,
    thread: item.thread,
    title: item.title,
    group_name: "",
    group_bot_count: 0,
    ...(item.kind === "task" && item.state ? { state: item.state } : {}),
    activity: "idle" as LiveActivity,
    ...(item.kind === "thread" ? {} : {}),
  };
}

export function taskStatusWord(derived: TaskStatusDerived): string {
  return t(derived.stateKey, derived.params);
}

/** The wait focus pointer a Task Status Card click should pass along. */
export function activeWaitPointer(
  entry: TaskStatusEntryHydration | undefined,
): TaskStatusWaitPointer | undefined {
  return entry?.active_wait;
}
