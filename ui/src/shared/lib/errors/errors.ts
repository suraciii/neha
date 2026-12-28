// What the client says when a command or a read fails.
//
// One function names every failure the client shows, so a surface that reports
// an error speaks the same words as any other. A failure carrying a copy key
// carries its own words; the codes below cover the Space's refusals and the
// network's.

import { ApiError } from "@/shared/http";
import { type MessageKey, t } from "@/shared/i18n";
import { ProtocolError } from "./protocolError";

/**
 * Names a credential or sign-up field failure the Control Plane reports with
 * its own code, so the entry forms and the Account page share one sentence.
 */
export function credentialFieldMessage(code: string): string | null {
  switch (code) {
    case "password_too_short":
      return t("error.password");
    case "invalid_current_password":
      return t("error.currentPassword");
    case "invalid_email":
      return t("error.email");
    case "invalid_username":
      return t("error.username");
    case "invalid_display_name":
      return t("error.displayName");
    default:
      return null;
  }
}

function failureCode(reason: unknown): string | null {
  if (reason === null || typeof reason !== "object" || !("code" in reason)) return null;
  const code = (reason as { code?: unknown }).code;
  return typeof code === "string" ? code : null;
}

/**
 * The outcome of a write whose refusal belongs beside the field that asked for
 * it. The refusal keeps the original error so the caller can read the Space's
 * sentence instead of flattening it.
 */
export type WriteOutcome = { ok: true } | { ok: false; error: unknown };

/** Whether a refusal is the Space rejecting a value the caller sent. */
export function isInvalidArgument(reason: unknown): boolean {
  return failureCode(reason) === "invalid_argument";
}

/**
 * The Space's own sentence for a refused value, when it gave one. `messageFor`
 * deliberately flattens every `invalid_argument` into one generic line; a
 * form whose value can be wrong in different ways (a working folder, a name)
 * needs the reason instead.
 */
export function invalidArgumentReason(reason: unknown): string | null {
  if (failureCode(reason) !== "invalid_argument") return null;
  const message = (reason as { message?: unknown }).message;
  return typeof message === "string" && message.trim() !== "" ? message.trim() : null;
}

/**
 * Names a refusal the Control Plane or a Space reports with its own code.
 * Console errors arrive wrapped in a page-local Error class, so the mapping
 * reads the code structurally and covers every transport that carries one.
 */
function refusalMessage(code: string): string | null {
  switch (code) {
    case "already_member":
      return t("error.alreadyMember");
    case "invitation_already_pending":
      return t("error.invitationAlreadyPending");
    case "invitation_not_pending":
      return t("error.invitationNotPending");
    case "membership_cleanup_pending":
      return t("error.membershipCleanupPending");
    case "name_taken":
      return t("error.nameTaken");
    case "email_unverified":
      return t("error.emailUnverified");
    case "direct_invitations_unavailable":
      return t("error.directInvitationsUnavailable");
    case "invitation_limit_reached":
      return t("error.invitationLimitReached");
    default:
      return null;
  }
}

/**
 * Names a Provider write's field failure. The shared invalid sentence says a
 * value is wrong without saying what to fix; both the first-run form and
 * Settings use this sentence for the values their Provider forms hold.
 */
export function providerWriteError(reason: unknown): unknown {
  const code = failureCode(reason);
  // A Provider write only fails for a field to fix or a temporary Space-side
  // read (catalog, discovery, hosted Models). Those sentences are written for
  // the reader; client network, session, and internal failures stay generic.
  if (code !== "invalid_argument" && code !== "unavailable") return reason;
  const message = (reason as { message?: unknown }).message;
  if (typeof message === "string" && message.trim() !== "") return message;
  return code === "invalid_argument" ? t("settings.providers.connect.invalid") : t("error.generic");
}

const MCP_DOMAIN_NOT_ALLOWED_REASON =
  "this Deployment does not allow connecting to that MCP server domain";

function forbiddenMessage(reason: { message?: unknown }): string {
  if (
    typeof reason.message === "string" &&
    reason.message.trim() === MCP_DOMAIN_NOT_ALLOWED_REASON
  ) {
    return t("error.mcpDomainNotAllowed");
  }
  return t("error.permission");
}

/** Names one failure in the User's words. */
export function messageFor(reason: unknown): string {
  if (
    reason !== null &&
    typeof reason === "object" &&
    "key" in reason &&
    typeof (reason as { key?: unknown }).key === "string"
  ) {
    const { key, params } = reason as { key: MessageKey; params?: Record<string, string | number> };
    return t(key, params);
  }
  if (reason instanceof ProtocolError) {
    const field = credentialFieldMessage(reason.code);
    if (field !== null) return field;
    const refusal = refusalMessage(reason.code);
    if (refusal !== null) return refusal;
    if (reason.code === "unauthorized") return t("error.session");
    if (reason.code === "forbidden") return forbiddenMessage(reason);
    if (reason.code === "not_found") return t("error.record");
    if (reason.code === "invalid_argument") return t("error.invalid");
    if (reason.code === "quota") return t("error.quota");
    if (reason.code === "rate_limited") return t("error.rateLimited");
    if (reason.code === "unavailable") return t("error.unavailable");
    if (reason.code === "conflict" || reason.code === "idempotency_conflict") {
      return t("error.conflict");
    }
    if (reason.code === "unsupported_version") return t("error.unsupportedVersion");
    if (
      reason.code === "closed" ||
      reason.code === "network" ||
      reason.code === "timeout" ||
      reason.code === "hello_timeout"
    ) {
      return t("error.unreachable");
    }
    return t("error.generic");
  }
  if (reason instanceof ApiError) {
    const field = credentialFieldMessage(reason.code);
    if (field !== null) return field;
    const refusal = refusalMessage(reason.code);
    if (refusal !== null) return refusal;
    if (reason.code === "unauthorized") return t("error.session");
    if (reason.code === "forbidden") return forbiddenMessage(reason);
    if (reason.code === "not_found") return t("error.record");
    if (reason.code === "rate_limited") return t("error.rate");
    if (reason.code === "quota") return t("error.quota");
    if (reason.code === "unavailable") return t("error.unavailable");
    if (reason.code === "conflict" || reason.code === "idempotency_conflict") {
      return t("error.conflict");
    }
    if (reason.code === "unsupported_version") return t("error.unsupportedVersion");
    if (reason.code === "invalid_email_code") return t("auth.verification.invalid");
    if (reason.code === "invalid_argument") return t("error.invalid");
    if (reason.code === "password_login_disabled") return t("error.passwordLoginDisabled");
    return t("error.generic");
  }
  // Carrier errors such as the Console's HostError keep their own code and
  // status. Known HTTP error codes map to localized copy first so Chinese
  // Console views (such as /invite) never fall back to raw English sentences.
  if (reason instanceof Error) {
    const code = failureCode(reason);
    if (code !== null) {
      const field = credentialFieldMessage(code);
      if (field !== null) return field;
      const refusal = refusalMessage(code);
      if (refusal !== null) return refusal;
      if (code === "unauthorized") return t("error.session");
      if (code === "rate_limited") return t("error.rate");
      if (code === "quota") return t("error.quota");
      if (code === "invalid_email_code") return t("auth.verification.invalid");
      if (code === "password_login_disabled") return t("error.passwordLoginDisabled");
      if ("status" in reason && typeof (reason as { status?: unknown }).status === "number") {
        const message = reason.message.trim();
        if (message !== "") return message;
      }
    }
  }
  if (reason instanceof TypeError) return t("error.unreachable");
  if (typeof reason === "string") return reason;
  return t("error.generic");
}
