import type { DeploymentConfig, HostAccount } from "@/shared/api";
import { ApiError } from "@/shared/http";
import { t } from "@/shared/i18n";
import { credentialFieldMessage } from "@/shared/lib/errors";
import {
  browserLocation,
  formatDeviceCode,
  fragmentToken,
  normalizeDeviceCode,
  returnToFromLocation,
  safeReturnTo,
} from "@/shared/lib/navigation";

export { formatDeviceCode, fragmentToken, normalizeDeviceCode, returnToFromLocation, safeReturnTo };

export type EntryMode = "login" | "setup" | "space-invite" | "register" | "reset";

export interface DeviceLoginContext {
  deviceCode: string | null;
  inviteRegisterHref: string | undefined;
}

/**
 * Extracts a pending terminal-approval code and invite-only registration link
 * when `returnTo` targets `/device`.
 */
export function deviceLoginFromReturnTo(
  returnTo: string,
  config: Pick<DeploymentConfig, "registration_mode"> | null | undefined,
  inviteToken?: string | null,
): DeviceLoginContext {
  if (returnTo === "" || !returnTo.startsWith("/") || returnTo.startsWith("//")) {
    return { deviceCode: null, inviteRegisterHref: undefined };
  }
  let parsed: URL;
  try {
    parsed = new URL(returnTo, "http://local.invalid");
  } catch {
    return { deviceCode: null, inviteRegisterHref: undefined };
  }
  const pathname = parsed.pathname.replace(/\/+$/, "") || "/";
  if (parsed.origin !== "http://local.invalid" || pathname !== "/device") {
    return { deviceCode: null, inviteRegisterHref: undefined };
  }
  const rawCode = parsed.searchParams.get("code")?.trim() ?? "";
  const normalized = rawCode === "" ? "" : normalizeDeviceCode(rawCode);
  const deviceCode = normalized === "" ? null : normalized;
  const token = inviteToken?.trim() ?? "";
  const inviteRegisterHref =
    token !== "" && config?.registration_mode !== "open"
      ? `/space-invite${deviceCode === null ? "" : `?device=${encodeURIComponent(deviceCode)}`}#${encodeURIComponent(token)}`
      : undefined;
  return { deviceCode, inviteRegisterHref };
}

/**
 * The home target an entry or Console fallback links to.
 *
 * A multi-Space (subdomain) Deployment may serve a custom homepage at `/` from
 * its reverse proxy, so Neha's own links stay on `/console`. Single-origin and
 * Local Deployments serve the Space at `/`.
 */
export function authHomeHref(config: { address_mode?: string | null } | null | undefined): string {
  return config?.address_mode === "subdomain" ? "/console" : "/";
}

export function clearFragment(): void {
  if (window.location.hash === "") return;
  // Keep the history entry's state so a fragment cleanup never erases the
  // Console's route step.
  window.history.replaceState(
    window.history.state,
    "",
    `${window.location.pathname}${window.location.search}`,
  );
}

export function entryError(reason: unknown, context: EntryMode, requireEmail?: boolean): string {
  if (reason instanceof ApiError) {
    if (context === "login" && reason.status === 401) {
      return requireEmail === false
        ? t("error.credentials.username")
        : t("error.credentials.email");
    }
    const field = credentialFieldMessage(reason.code);
    if (field !== null) return field;
    if (reason.code === "challenge_expired") return t("auth.authenticator.timeout");
    if (reason.code === "rate_limited") return t("error.rate");
    if (reason.code === "account_exists") return t("auth.spaceInvite.accountExists");
    if (context === "register" && reason.status === 403 && reason.code === "forbidden") {
      return t("auth.register.exists");
    }
    if (reason.code === "registration_closed") return t("auth.register.closed");
    if (reason.code === "name_taken") return t("auth.spaceInvite.nameTaken");
    if (reason.code === "invalid_email_code") return t("auth.verification.invalid");
    if (reason.code === "invitation_used") return t("auth.spaceInvite.used");
    if (reason.code === "invitation_expired") return t("auth.spaceInvite.expired");
    if (reason.code === "invitation_revoked") return t("auth.spaceInvite.revoked");
    if (reason.code === "password_login_disabled") return t("error.passwordLoginDisabled");
    if (reason.status === 404 || reason.status === 410) {
      return context === "space-invite" || context === "register"
        ? t("auth.spaceInvite.invalid")
        : t("error.generic");
    }
    if (reason.code === "invalid_argument") return t("error.invalid");
  }
  if (reason instanceof TypeError) return t("error.unreachable");
  return t("error.generic");
}

export function invitationError(
  reason: unknown,
): "used" | "expired" | "revoked" | "invalid" | "failed" {
  if (reason instanceof ApiError) {
    if (reason.code === "invitation_used") return "used";
    if (reason.code === "invitation_expired") return "expired";
    if (reason.code === "invitation_revoked") return "revoked";
    if (reason.status === 400 || reason.status === 404 || reason.status === 410) return "invalid";
  }
  return "failed";
}

export function openAnswer(url: string): void {
  try {
    const target = new URL(url, window.location.origin);
    if (target.protocol !== "https:" && target.protocol !== "http:") return;
    if (target.username !== "" || target.password !== "") return;
    browserLocation.assign(target.href);
  } catch {
    // A malformed answer never becomes a navigation target.
  }
}

export function identifierLabel(config: DeploymentConfig | null): string {
  if (config === null) return t("auth.identifier.any");
  return config.require_email === true ? t("auth.identifier.email") : t("auth.identifier.username");
}

export function accountLabel(account: HostAccount): string {
  return account.email ?? account.username ?? account.display_name;
}

export function normalizeCode(value: string): string {
  return value.replace(/\D/g, "").slice(0, 6);
}
