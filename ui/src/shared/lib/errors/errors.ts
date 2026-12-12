// What the client says when a command or a read fails.
//
// One function names every failure the client shows, so a surface that reports
// an error speaks the same words as any other. A failure carrying a copy key
// carries its own words; the codes below cover the Space's refusals and the
// network's.

import { ApiError, ProtocolError } from "@/shared/api";
import { type MessageKey, t } from "@/shared/i18n";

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

function providerFailureCode(reason: unknown): string | null {
  if (reason === null || typeof reason !== "object" || !("code" in reason)) return null;
  const code = (reason as { code?: unknown }).code;
  return typeof code === "string" ? code : null;
}

/**
 * Names a Provider write's field failure. The shared invalid sentence says a
 * value is wrong without saying what to fix; both the first-run form and
 * Settings use this sentence for the values their Provider forms hold.
 */
export function providerWriteError(reason: unknown): unknown {
  const code = providerFailureCode(reason);
  // A Provider write only fails for a field to fix or a temporary Space-side
  // read (catalog, discovery, hosted Models). Those sentences are written for
  // the reader; client network, session, and internal failures stay generic.
  if (code !== "invalid_argument" && code !== "unavailable") return reason;
  const message = (reason as { message?: unknown }).message;
  if (typeof message === "string" && message.trim() !== "") return message;
  return code === "invalid_argument" ? t("settings.providers.connect.invalid") : t("error.generic");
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
    if (reason.code === "unauthorized") return t("error.session");
    if (reason.code === "forbidden") return t("error.permission");
    if (reason.code === "not_found") return t("error.record");
    if (reason.code === "invalid_argument") return t("error.invalid");
    if (reason.code === "quota") return t("error.quota");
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
    if (reason.code === "unauthorized") return t("error.session");
    if (reason.code === "forbidden") return t("error.permission");
    if (reason.code === "not_found") return t("error.record");
    if (reason.code === "rate_limited") return t("error.rate");
    if (reason.code === "quota") return t("error.quota");
    if (reason.code === "invalid_argument") return t("error.invalid");
    if (reason.code === "password_login_disabled") return t("error.passwordLoginDisabled");
    return t("error.generic");
  }
  if (reason instanceof TypeError) return t("error.unreachable");
  if (typeof reason === "string") return reason;
  return t("error.generic");
}
