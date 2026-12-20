// One rule decides whether a Run's failure points at the Model or Provider
// layer. Run details and the Activity card both offer Settings → Models by it,
// so the shortcut appears in both surfaces for the same reasons.

import type { RunActivity } from "@/shared/api";
import type { MessageKey } from "@/shared/i18n";

// The stable failure classes a Run's end can name. The client owns the
// wording and next step for each; the record keeps the raw failure text for
// diagnosis.
export type RunFailureCode =
  | "truncated"
  | "filtered"
  | "stream_ended"
  | "empty_reply"
  | "context_too_long"
  | "rate_limited"
  | "auth_failed"
  | "provider_unavailable"
  | "request_rejected"
  | "budget_exceeded"
  | "quota_exceeded";

const KNOWN_FAILURE_CODES: readonly RunFailureCode[] = [
  "truncated",
  "filtered",
  "stream_ended",
  "empty_reply",
  "context_too_long",
  "rate_limited",
  "auth_failed",
  "provider_unavailable",
  "request_rejected",
  "budget_exceeded",
  "quota_exceeded",
];

const FAILURE_KEYS: Record<RunFailureCode, MessageKey> = {
  truncated: "chat.failure.truncated",
  filtered: "chat.failure.filtered",
  stream_ended: "chat.failure.stream_ended",
  empty_reply: "chat.failure.empty_reply",
  context_too_long: "chat.failure.context_too_long",
  rate_limited: "chat.failure.rate_limited",
  auth_failed: "chat.failure.auth_failed",
  provider_unavailable: "chat.failure.provider_unavailable",
  request_rejected: "chat.failure.request_rejected",
  budget_exceeded: "chat.failure.budget_exceeded",
  quota_exceeded: "chat.failure.quota_exceeded",
};

/** The copy key that explains one failure class in the reader's language. */
export function failureKey(code: RunFailureCode): MessageKey {
  return FAILURE_KEYS[code];
}

// Historical records carry only the English failure text. Matching its known
// phrases gives a Chinese reader the same explanation a coded failure gets,
// while an unknown failure, such as a tool's own error, stays untouched.
const LEGACY_FAILURE_MARKERS: readonly [RunFailureCode, readonly string[]][] = [
  ["truncated", ["the provider cut the reply at its output limit"]],
  ["filtered", ["the provider filtered the reply"]],
  ["stream_ended", ["the provider closed the stream before the reply was complete"]],
  ["empty_reply", ["the model returned an empty reply"]],
  ["context_too_long", ["the request is larger than the model's context"]],
  ["rate_limited", ["the provider rate-limited the call"]],
  ["auth_failed", ["the provider rejected the credential"]],
  [
    "provider_unavailable",
    [
      "the provider failed (http",
      "the provider could not be reached",
      "the provider reported an error",
      "the provider's reply did not fit the protocol",
      "the deployment's hosted model service is temporarily unavailable",
    ],
  ],
  ["request_rejected", ["the provider rejected the request"]],
  ["budget_exceeded", ["i stopped this run at its next safe point because it reached its"]],
  [
    "quota_exceeded",
    [
      "spending limit is reached",
      "spending limit was reached",
      "hosted model credit is exhausted",
      "hosted model access is suspended",
      "hosted models are paused",
      "cannot verify space spending quota",
      "has no configured price",
    ],
  ],
];

/**
 * The stable failure class for a Run, preferring the record's own code and
 * falling back to the known English failure text of an older record.
 */
export function failureCodeOf(
  errorCode: string | null | undefined,
  failure: string | null | undefined,
): RunFailureCode | null {
  if (errorCode && (KNOWN_FAILURE_CODES as readonly string[]).includes(errorCode)) {
    return errorCode as RunFailureCode;
  }
  const text = (failure ?? "").toLowerCase();
  if (text === "") return null;
  for (const [code, markers] of LEGACY_FAILURE_MARKERS) {
    if (markers.some((marker) => text.includes(marker))) return code;
  }
  return null;
}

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
