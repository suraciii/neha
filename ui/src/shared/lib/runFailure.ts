// One rule decides whether a Run's failure points at the Model or Provider
// layer. Run details and the Activity card both offer Settings → Models by it,
// so the shortcut appears in both surfaces for the same reasons.

import type { RunActivity } from "@/shared/api";

const MODEL_FAILURE_MARKERS = [
  "provider",
  "model",
  "api key",
  "credential",
  "unauthorized",
  "base url",
  "/v1",
];

/** Whether a Run failure names its Model or Provider rather than a tool. */
export function failureLooksLikeModel(failure: string | null | undefined): boolean {
  const text = (failure ?? "").toLowerCase();
  return MODEL_FAILURE_MARKERS.some((marker) => text.includes(marker));
}

const OFFLINE_COMPUTER_MARKERS = [
  "is offline, so nothing can run there now",
  "the source computer is offline, so nothing can be read there now",
];

/** Whether a Run failure is the Space refusing a Computer that is offline. */
export function failureLooksLikeOfflineComputer(failure: string | null | undefined): boolean {
  const text = (failure ?? "").toLowerCase();
  return OFFLINE_COMPUTER_MARKERS.some((marker) => text.includes(marker));
}

/**
 * The Computer a failed Action names, or `null` when the record has no
 * Computer (an old action, which reads as Home). A Run with no failed Action
 * returns `undefined`: its Run-level error belongs to the Home.
 */
export function failedActionComputer(activity: RunActivity): string | null | undefined {
  const failed = [...activity.actions].reverse().find((action) => action.status === "failed");
  // A Run-level error can coexist with the failed Action that produced it;
  // the Action's named Computer is the stronger fact when it exists.
  if (!failed) return undefined;
  return (failed as { computer?: string | null }).computer ?? null;
}

/**
 * Whether an offline refusal belongs to this machine. A failed Action names
 * its Computer, or the Home when the record predates per-action Computers; a
 * Run-level error with no failed Action belongs to the Home.
 */
export function offlineFailureBelongsToComputer(
  activity: RunActivity,
  homeComputerId: string | null | undefined,
  thisComputerId: string | null | undefined,
): boolean {
  if (thisComputerId === null || thisComputerId === undefined) return false;
  if (homeComputerId !== thisComputerId) return false;
  const actionComputer = failedActionComputer(activity);
  return (
    actionComputer === undefined || actionComputer === null || actionComputer === thisComputerId
  );
}
