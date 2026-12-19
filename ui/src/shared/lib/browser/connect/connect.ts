// How both halves of a Browser connect read the same refusals.
//
// The phone polls a request, the signed-in computer reads its state, and the
// computer approves or denies the phone's code. The server answers an expired
// or spent request the same way for all of them, so one pair of predicates
// keeps the two surfaces agreeing on what "expired" and "too many" mean.

import { ApiError } from "@/shared/api";

/** Whether a refusal means the connect request is gone or its code expired. */
export function connectRequestGone(reason: unknown): boolean {
  return (
    reason instanceof ApiError &&
    (reason.status === 404 || reason.status === 410 || reason.code === "expired")
  );
}

/** Whether a refusal is the server's rate limit on connect attempts. */
export function connectRateLimited(reason: unknown): boolean {
  return reason instanceof ApiError && (reason.status === 429 || reason.code === "rate_limited");
}
