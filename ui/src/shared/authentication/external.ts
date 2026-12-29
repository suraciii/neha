// External sign-in happens as a full browser navigation, not a fetch: the
// Control Plane's `start` route answers with a redirect to the identity
// provider, and its `callback` route returns to a page that reads the failure
// or the link it made below from its own address. These helpers keep every
// sign-in surface building that URL and explaining that answer the same way.

import { hostEndpoints } from "@/generated/endpoints";
import type { ExternalSignInRequest } from "@/shared/api";
import { api } from "@/shared/http";
import { type MessageKey, t } from "@/shared/i18n";

export { oauthErrorCode } from "@/shared/lib/navigation";

/** The query values a provider sign-in must carry through the redirect. */
export interface ExternalStartOptions {
  /** A safe in-site path to open once the sign-in finishes. */
  returnTo?: string;
  /** The Account invitation the sign-in was opened to redeem. */
  invite?: string;
  /** The Space invitation the sign-in was opened to accept. */
  spaceInvite?: string;
}

/**
 * The start route on this Deployment, carrying only a return path.
 *
 * An invitation token is a secret and never enters this URL: a sign-in that
 * redeems one asks the route for the provider's address in a request body
 * instead (see `externalSignInUrl`).
 */
export function externalStartUrl(providerId: string, options: ExternalStartOptions = {}): string {
  const query = options.returnTo ? `?return_to=${encodeURIComponent(options.returnTo)}` : "";
  return `${window.location.origin}${hostEndpoints.oauthByProviderStart(providerId)}${query}`;
}

/**
 * The address to hand the browser to start a provider sign-in.
 *
 * An invitation token must never reach a URL query, where reverse proxies,
 * gateways, and browser history would record it. A sign-in that redeems one
 * therefore asks the Control Plane for the provider's address in a POST body
 * and hands the browser to the answer. A sign-in without an invitation keeps
 * the older GET route, which redirects the browser itself.
 */
export async function externalSignInUrl(
  providerId: string,
  options: ExternalStartOptions = {},
): Promise<string> {
  if (!options.invite && !options.spaceInvite) {
    return externalStartUrl(providerId, { returnTo: options.returnTo });
  }
  const request: ExternalSignInRequest = { providerId };
  if (options.returnTo) request.returnTo = options.returnTo;
  if (options.invite) request.invite = options.invite;
  if (options.spaceInvite) request.spaceInvite = options.spaceInvite;
  const answer = await api.startExternalSignIn(request);
  return answer.url;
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
  link_in_account: "auth.external.linkInAccount",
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
export function oauthErrorText(code: string, emailDelivery?: boolean): string {
  if (code === "verify_first" && emailDelivery === false) {
    return t("auth.external.linkInAccount");
  }
  return t(OAUTH_ERROR_KEYS[code] ?? "auth.external.failed");
}

// Drops one consumed callback value from the address bar so a reload does not
// announce an old answer again, while every other query value stays.
function clearOAuthParam(name: string): void {
  const url = new URL(window.location.href);
  if (!url.searchParams.has(name)) return;
  url.searchParams.delete(name);
  // Keep the current history entry's state: the Console (and the Space view)
  // reads its route state from it, and clearing one callback value must not
  // erase a step the shell tracks.
  window.history.replaceState(window.history.state, "", `${url.pathname}${url.search}${url.hash}`);
}

/** Drops the consumed `oauth_error` so a reload does not explain it again. */
export function clearOAuthError(): void {
  clearOAuthParam("oauth_error");
}

/** Drops the consumed `oauth_pending` so a reload does not finish it again. */
export function clearOAuthPending(): void {
  clearOAuthParam("oauth_pending");
}
