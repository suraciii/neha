// External sign-in happens as a full browser navigation, not a fetch: the
// Control Plane's `start` route answers with a redirect to the identity
// provider, and its `callback` route returns to a page that reads the failure
// or the link it made below from its own address. These helpers keep every
// sign-in surface building that URL and explaining that answer the same way.
import { type MessageKey, t } from "@/shared/i18n";

/** The query values a provider sign-in must carry through the redirect. */
export interface ExternalStartOptions {
  /** A safe in-site path to open once the sign-in finishes. */
  returnTo?: string;
  /** The Account invitation the sign-in was opened to redeem. */
  invite?: string;
  /** The Space invitation the sign-in was opened to accept. */
  spaceInvite?: string;
}

/** The start route on this Deployment, with only the values that were given. */
export function externalStartUrl(providerId: string, options: ExternalStartOptions = {}): string {
  const query: string[] = [];
  if (options.returnTo) query.push(`return_to=${encodeURIComponent(options.returnTo)}`);
  if (options.invite) query.push(`invite=${encodeURIComponent(options.invite)}`);
  if (options.spaceInvite) query.push(`space_invite=${encodeURIComponent(options.spaceInvite)}`);
  const suffix = query.length === 0 ? "" : `?${query.join("&")}`;
  return `${window.location.origin}/api/host/oauth/${encodeURIComponent(providerId)}/start${suffix}`;
}

/** The failure code the callback returned, when this page is its landing page. */
export function oauthErrorCode(): string | null {
  const value = new URLSearchParams(window.location.search).get("oauth_error")?.trim();
  return value === undefined || value === "" ? null : value;
}

/** The provider the callback linked, when this page is its landing page. */
export function oauthLinkedProvider(): string | null {
  const value = new URLSearchParams(window.location.search).get("oauth_linked")?.trim();
  return value === undefined || value === "" ? null : value;
}

/** The one-time value a link callback left for this browser to finish. */
export function oauthPendingLink(): string | null {
  const value = new URLSearchParams(window.location.search).get("oauth_pending")?.trim();
  return value === undefined || value === "" ? null : value;
}

const OAUTH_ERROR_KEYS: Record<string, MessageKey> = {
  cancelled: "auth.external.cancelled",
  expired: "auth.external.expired",
  refused: "auth.external.refused",
  unavailable: "auth.external.unavailable",
  unverified: "auth.external.unverified",
  verify_first: "auth.external.verifyFirst",
  domain: "auth.external.domain",
  taken: "auth.external.taken",
  invitation: "auth.external.invitation",
  allows_no_sign_up: "auth.external.allowsNoSignUp",
  setup_required: "auth.external.setupRequired",
  failed: "auth.external.failed",
};

/**
 * The actionable sentence for a callback failure code. A code this client does
 * not know still reads as a failed sign-in with a next step, never as a bare
 * error name.
 */
export function oauthErrorText(code: string): string {
  return t(OAUTH_ERROR_KEYS[code] ?? "auth.external.failed");
}

// Drops one consumed callback value from the address bar so a reload does not
// announce an old answer again, while every other query value stays.
function clearOAuthParam(name: string): void {
  const url = new URL(window.location.href);
  if (!url.searchParams.has(name)) return;
  url.searchParams.delete(name);
  window.history.replaceState(null, "", `${url.pathname}${url.search}${url.hash}`);
}

/** Drops the consumed `oauth_error` so a reload does not explain it again. */
export function clearOAuthError(): void {
  clearOAuthParam("oauth_error");
}

/** Drops the consumed `oauth_linked` so a reload does not announce it again. */
export function clearOAuthLinked(): void {
  clearOAuthParam("oauth_linked");
}

/** Drops the consumed `oauth_pending` so a reload does not finish it again. */
export function clearOAuthPending(): void {
  clearOAuthParam("oauth_pending");
}
