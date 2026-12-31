// What the client says when a command or a read fails.
//
// One function names every failure the client shows, so a surface that reports
// an error speaks the same words as any other. A failure carrying a copy key
// carries its own words; the codes below cover the Space's refusals and the
// network's.

import type { ErrorCode } from "@/generated/error";
import type { HostErrorCode } from "@/generated/host";
import { ApiError } from "@/shared/http";
import { type MessageKey, t } from "@/shared/i18n";
import { ProtocolError } from "./protocolError";

function ownLookup<T>(table: Partial<Record<string, T>>, key: string): T | undefined {
  return Object.hasOwn(table, key) ? table[key] : undefined;
}

const CREDENTIAL_FIELD_MESSAGES: Partial<Record<HostErrorCode, MessageKey>> = {
  password_too_short: "error.password",
  invalid_current_password: "error.currentPassword",
  invalid_email: "error.email",
  invalid_username: "error.username",
  invalid_display_name: "error.displayName",
};

/**
 * Names a credential or sign-up field failure the Control Plane reports with
 * its own code, so the entry forms and the Account page share one sentence.
 */
export function credentialFieldMessage(code: string): string | null {
  const key = ownLookup(CREDENTIAL_FIELD_MESSAGES, code);
  return key === undefined ? null : t(key);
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
 * Whether a refusal means the caller lost read access or the object is gone
 * (`forbidden`/`not_found` on the wire or HTTP 403/404).
 */
export function isAccessLost(reason: unknown): boolean {
  if (reason instanceof ProtocolError) {
    return reason.code === "forbidden" || reason.code === "not_found";
  }
  if (typeof reason === "object" && reason !== null) {
    const value = reason as { code?: unknown; status?: unknown };
    if (value.code === "forbidden" || value.code === "not_found") return true;
    if (value.status === 403 || value.status === 404) return true;
  }
  return false;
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

const REFUSAL_MESSAGES: Partial<Record<HostErrorCode, MessageKey>> = {
  already_member: "error.alreadyMember",
  invitation_already_pending: "error.invitationAlreadyPending",
  invitation_not_pending: "error.invitationNotPending",
  membership_cleanup_pending: "error.membershipCleanupPending",
  name_taken: "error.nameTaken",
  email_unverified: "error.emailUnverified",
  direct_invitations_unavailable: "error.directInvitationsUnavailable",
  invitation_limit_reached: "error.invitationLimitReached",
};

/**
 * Names a refusal the Control Plane or a Space reports with its own code.
 * Console errors arrive wrapped in a page-local Error class, so the mapping
 * reads the code structurally and covers every transport that carries one.
 */
function refusalMessage(code: string): string | null {
  const key = ownLookup(REFUSAL_MESSAGES, code);
  return key === undefined ? null : t(key);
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

const PROTOCOL_ERROR_MESSAGES: Partial<Record<ErrorCode, MessageKey>> = {
  unauthorized: "error.session",
  forbidden: "error.permission",
  mcp_domain_not_allowed: "error.mcpDomainNotAllowed",
  not_found: "error.record",
  invalid_argument: "error.invalid",
  quota: "error.quota",
  rate_limited: "error.rateLimited",
  unavailable: "error.unavailable",
  conflict: "error.conflict",
  idempotency_conflict: "error.conflict",
  unsupported_version: "error.unsupportedVersion",
};

const API_ERROR_MESSAGES: Partial<Record<ErrorCode | HostErrorCode, MessageKey>> = {
  unauthorized: "error.session",
  forbidden: "error.permission",
  mcp_domain_not_allowed: "error.mcpDomainNotAllowed",
  not_found: "error.record",
  rate_limited: "error.rate",
  quota: "error.quota",
  unavailable: "error.unavailable",
  conflict: "error.conflict",
  idempotency_conflict: "error.conflict",
  unsupported_version: "error.unsupportedVersion",
  invalid_email_code: "auth.verification.invalid",
  invalid_argument: "error.invalid",
  password_login_disabled: "error.passwordLoginDisabled",
};

const CARRIER_ERROR_MESSAGES: Partial<Record<ErrorCode | HostErrorCode, MessageKey>> = {
  unauthorized: "error.session",
  mcp_domain_not_allowed: "error.mcpDomainNotAllowed",
  rate_limited: "error.rate",
  quota: "error.quota",
  invalid_email_code: "auth.verification.invalid",
  password_login_disabled: "error.passwordLoginDisabled",
};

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
    const mapped = ownLookup(PROTOCOL_ERROR_MESSAGES, reason.code);
    if (mapped !== undefined) return t(mapped);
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
  if (
    (reason instanceof Error ||
      (typeof DOMException !== "undefined" && reason instanceof DOMException)) &&
    (reason as { name?: unknown }).name === "TimeoutError"
  ) {
    return t("error.unreachable");
  }
  if (reason instanceof ApiError) {
    const field = credentialFieldMessage(reason.code);
    if (field !== null) return field;
    const refusal = refusalMessage(reason.code);
    if (refusal !== null) return refusal;
    const mapped = ownLookup(API_ERROR_MESSAGES, reason.code);
    if (mapped !== undefined) return t(mapped);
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
      const mapped = ownLookup(CARRIER_ERROR_MESSAGES, code);
      if (mapped !== undefined) return t(mapped);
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
