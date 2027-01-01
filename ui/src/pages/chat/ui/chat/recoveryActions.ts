import type { Account, Group, Message, RunActivity } from "@/shared/api";
import { messageFiles } from "@/shared/lib/chat";
import type { RunFailureCode } from "@/shared/lib/errors";
import { failureCodeOf, isTransientRunFailure, localizedFailureCopy } from "@/shared/lib/errors";
import { canPostGroup } from "../../model/groupAuthority";
import type { ChatRow } from "./rows";

function failureCopyKey(
  failure: string | null | undefined,
  errorCode: string | null | undefined,
  loc: string,
  viewerIsAdmin: boolean,
): string | null {
  return localizedFailureCopy(failure, errorCode, loc, viewerIsAdmin)?.key ?? null;
}

/** The failure class of a Bot Message's Run, from its Activity or its text. */
export function bubbleFailureCode(
  message: Message,
  activity: RunActivity | undefined,
): RunFailureCode | null {
  if (message.author.kind !== "bot" || message.run === null) return null;
  if (activity && !activity.failed) return null;
  const activityCode =
    activity?.failed && activity.error !== null
      ? failureCodeOf(activity.errorCode, activity.error)
      : null;
  return activityCode ?? failureCodeOf(undefined, message.text);
}

/** The failure class carried by a failed Activity, when it names one. */
export function activityFailureCode(activity: RunActivity | undefined): RunFailureCode | null {
  if (!activity?.failed || activity.error === null) return null;
  return failureCodeOf(activity.errorCode, activity.error);
}

/**
 * Whether a Bot Message records only a recognizable failure sentence (no kept
 * prose) instead of carrying generated content.
 */
export function failureOnlyMessage(
  message: Message,
  activity: RunActivity | undefined,
  loc: string,
  viewerIsAdmin: boolean,
): boolean {
  if (message.author.kind !== "bot" || message.run === null) return false;
  if (activity && !activity.failed) return false;
  if (activity?.failed && activity.error !== null) {
    return (
      message.text === activity.error ||
      failureCopyKey(message.text, undefined, loc, viewerIsAdmin) !== null
    );
  }
  return failureCopyKey(message.text, undefined, loc, viewerIsAdmin) !== null;
}

export interface FailedActivityCarriesErrorInput {
  group: Group | null | undefined;
  message: Message;
  activity: RunActivity | undefined;
  rowIndex: number;
  rowCount: number;
  failed: boolean;
  hasFilesOrCardOrCreatedBots: boolean;
  loc: string;
  viewerIsAdmin: boolean;
}

/**
 * Whether a 1:1 failure-only Bot Message is deduplicated into the failed
 * ActivityCard directly below it instead of drawing its own bubble.
 */
export function failedActivityCarriesErrorFor(input: FailedActivityCarriesErrorInput): boolean {
  const { group, message, activity, rowIndex, rowCount, failed, loc, viewerIsAdmin } = input;
  if (group || message.author.kind !== "bot" || message.run === null) return false;
  if (rowIndex !== rowCount - 1) return false;
  if (!failed) return false;
  if (!activity?.failed || activity.error === null) return false;
  if (message.text !== activity.error) {
    const messageKey = failureCopyKey(message.text, undefined, loc, viewerIsAdmin);
    const activityKey = failureCopyKey(activity.error, activity.errorCode, loc, viewerIsAdmin);
    if (messageKey === null || messageKey !== activityKey) return false;
  }
  return !input.hasFilesOrCardOrCreatedBots;
}

export interface RetryPreviousInput {
  message: Message;
  previous: Message | undefined;
  accountId: string;
  group: boolean;
  thread: boolean;
}

/** Whether the message immediately before this Bot failure can be resent. */
export function canRetryPreviousUserMessage(input: RetryPreviousInput): boolean {
  const { message, previous, accountId, group, thread } = input;
  return (
    message.automation == null &&
    message.run !== null &&
    !(group && !thread) &&
    previous !== undefined &&
    (message.reply_to == null || message.reply_to === previous.id) &&
    ((previous.runs?.length ?? 0) === 0 || (previous.runs ?? []).includes(message.run)) &&
    previous.author.kind === "user" &&
    previous.author.id === accountId &&
    previous.text.trim().length > 0 &&
    messageFiles(previous).length === 0
  );
}

export interface BubbleTransientRetryInput {
  message: Message;
  activity: RunActivity | undefined;
  rows: readonly ChatRow[];
  rowIndex: number;
  group: Group | null | undefined;
  account: Account;
  unavailable: boolean;
  submitting: boolean;
  busy: boolean;
  retiring: boolean;
  retrying: boolean;
  waiting: boolean;
  anyActivityNotFailed: boolean;
  failedActivityCarriesError: boolean;
}

/**
 * Whether a Bot failure bubble will actually render its inline Retry/Continue
 * action. The Message row and the Activity card share this rule so the card
 * never duplicates a recovery action the bubble already offers, and never
 * hides its own action while the bubble has none.
 */
export function bubbleTransientRetryEligible(input: BubbleTransientRetryInput): boolean {
  const { message, activity, rows, rowIndex, group, account } = input;
  if (message.author.kind !== "bot" || message.run === null) return false;
  if (input.failedActivityCarriesError) return false;
  if (rowIndex < 0) return false;
  if (group) {
    if (rows.length - 1 - rowIndex > 2) return false;
    let latestForBot = -1;
    for (let index = rows.length - 1; index >= 0; index -= 1) {
      const author = rows[index]?.message.author;
      if (author?.kind === "bot" && author.id === message.author.id) {
        latestForBot = index;
        break;
      }
    }
    if (latestForBot !== rowIndex) return false;
  } else if (rowIndex !== rows.length - 1) {
    return false;
  }
  if (
    input.unavailable ||
    input.submitting ||
    input.busy ||
    input.retiring ||
    input.retrying ||
    input.waiting ||
    input.anyActivityNotFailed
  ) {
    return false;
  }
  if (group) {
    if (group.archived === true || !canPostGroup(group, account)) return false;
    const botInGroup = group.members.some(
      (entry) => entry.member.kind === "bot" && entry.member.id === message.author.id,
    );
    if (!botInGroup) return false;
  }
  if (activity && !activity.failed) return false;
  return isTransientRunFailure(bubbleFailureCode(message, activity));
}
