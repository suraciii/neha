import type { Message, RunActivity } from "@/shared/api";
import { isTransientRunFailure } from "@/shared/lib/errors";
import { bubbleFailureCode, failureOnlyMessage } from "./recoveryActions";
import type { ChatRow } from "./rows";

function convergenceTransient(
  message: Message,
  activity: RunActivity | undefined,
  loc: string,
  viewerIsAdmin: boolean,
): boolean {
  if (!failureOnlyMessage(message, activity, loc, viewerIsAdmin)) return false;
  const code = bubbleFailureCode(message, activity);
  // An interrupted Run warns that the service restarted with an unconfirmed
  // action result; repeated-failure convergence must not hide that warning.
  return isTransientRunFailure(code) && code !== "interrupted";
}

function isFailureOnlyTransient(
  candidate: Message,
  activityIndex: ReadonlyMap<string, RunActivity>,
  loc: string,
  viewerIsAdmin: boolean,
): boolean {
  if (candidate.author.kind !== "bot" || candidate.run === null) return false;
  return convergenceTransient(candidate, activityIndex.get(candidate.run), loc, viewerIsAdmin);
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
  if (!convergenceTransient(message, activity, loc, viewerIsAdmin)) return false;
  for (let at = index - 1; at >= 0; at -= 1) {
    const candidate = rows[at]?.message;
    if (candidate === undefined) continue;
    if (candidate.author.kind !== "bot" || candidate.author.id !== message.author.id) continue;
    return isFailureOnlyTransient(candidate, activityIndex, loc, viewerIsAdmin);
  }
  return false;
}
