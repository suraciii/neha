import type { Message, RunActivity } from "@/shared/api";
import { failureCodeOf, isTransientRunFailure, localizedFailureCopy } from "@/shared/lib/errors";
import type { ChatRow } from "./rows";

function failureTextIsKnown(text: string, loc: string, viewerIsAdmin: boolean): boolean {
  return localizedFailureCopy(text, undefined, loc, viewerIsAdmin) !== null;
}

function isFailureOnlyTransient(
  candidate: Message,
  activityIndex: ReadonlyMap<string, RunActivity>,
  loc: string,
  viewerIsAdmin: boolean,
): boolean {
  if (candidate.author.kind !== "bot" || candidate.run === null) return false;
  const activity = activityIndex.get(candidate.run);
  if (activity && !activity.failed) return false;
  const failureOnly =
    activity?.failed && activity.error !== null
      ? candidate.text === activity.error || failureTextIsKnown(candidate.text, loc, viewerIsAdmin)
      : failureTextIsKnown(candidate.text, loc, viewerIsAdmin);
  if (!failureOnly) return false;
  const code =
    activity?.failed && activity.error !== null
      ? (failureCodeOf(activity.errorCode, activity.error) ??
        failureCodeOf(undefined, candidate.text))
      : failureCodeOf(undefined, candidate.text);
  return isTransientRunFailure(code);
}

/**
 * Whether the Bot Message at `index` is the second consecutive transient
 * failure from its Bot. Only the nearest earlier message by that Bot is
 * compared; messages from other authors may sit in between, while a successful
 * or non-failure reply from the Bot ends the sequence.
 */
export function repeatedTransientFailureAt(
  message: Message,
  activity: RunActivity | undefined,
  rows: readonly ChatRow[],
  index: number,
  activityIndex: ReadonlyMap<string, RunActivity>,
  loc: string,
  viewerIsAdmin: boolean,
): boolean {
  if (message.author.kind !== "bot" || message.run === null) return false;
  if (index < 0) return false;
  if (activity && !activity.failed) return false;
  const failureOnly =
    activity?.failed && activity.error !== null
      ? message.text === activity.error || failureTextIsKnown(message.text, loc, viewerIsAdmin)
      : failureTextIsKnown(message.text, loc, viewerIsAdmin);
  if (!failureOnly) return false;
  const code =
    activity?.failed && activity.error !== null
      ? (failureCodeOf(activity.errorCode, activity.error) ??
        failureCodeOf(undefined, message.text))
      : failureCodeOf(undefined, message.text);
  if (!isTransientRunFailure(code)) return false;
  for (let at = index - 1; at >= 0; at -= 1) {
    const candidate = rows[at]?.message;
    if (candidate === undefined) continue;
    if (candidate.author.kind !== "bot" || candidate.author.id !== message.author.id) continue;
    return isFailureOnlyTransient(candidate, activityIndex, loc, viewerIsAdmin);
  }
  return false;
}
