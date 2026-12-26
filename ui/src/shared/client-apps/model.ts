// The client-apps model the Web guidance renders.
//
// The wire shape is the generated one: `DeploymentConfig` and `SpaceBootstrap`
// both carry the optional `client_downloads` / `client_downloads_disabled`
// fields, and `appDownloadStateFrom` reads either answer. A source this build
// does not know (`unknown`, from a newer server) offers the releases page, the
// same way an N-1 server's silence does.

import type { ClientDownloadsConfig } from "@/generated/host";

/** Where the server got the download addresses it handed out. */
export type ClientDownloadSource = ClientDownloadsConfig["source"];

/**
 * The download addresses a server resolved for its own version. Every slot is
 * optional: a directory that holds only an APK sends only the Android slot,
 * and a development build sends only the releases page.
 */
export type ClientDownloadsView = ClientDownloadsConfig;

/** The two optional wire fields every bootstrap and host config may carry. */
export interface ClientDownloadsWire {
  client_downloads?: ClientDownloadsView;
  client_downloads_disabled?: boolean;
}

export interface AppDownloadState {
  /** null when the server sent none or turned downloads off; an older server that sends neither leaves null too. */
  downloads: ClientDownloadsView | null;
  disabled: boolean;
}

/** The official releases page, the one place an N-1 server still leaves to send a reader. */
export const OFFICIAL_RELEASES_URL = "https://github.com/suraciii/neha/releases";

/** Reads the state from the wire fields. A server that sends neither keeps the releases page. */
export function appDownloadStateFrom(
  wire: ClientDownloadsWire | null | undefined,
): AppDownloadState {
  return {
    downloads: wire?.client_downloads ?? null,
    disabled: wire?.client_downloads_disabled === true,
  };
}

/**
 * The downloads to offer, after the Operator's off switch and the N-1
 * fallback. null means no native download and no external link at all; only
 * the browser guidance remains.
 */
export function effectiveClientDownloads(state: AppDownloadState): ClientDownloadsView | null {
  if (state.disabled) return null;
  const downloads = state.downloads;
  if (downloads === null || downloads.source === "unknown") {
    return { source: "official", releases_url: OFFICIAL_RELEASES_URL };
  }
  return downloads;
}

/** Whether a host only answers on this computer, so a phone can never reach it. */
export function isLoopbackHostname(hostname: string): boolean {
  const host = hostname
    .trim()
    .toLowerCase()
    .replace(/^\[(.*)\]$/, "$1");
  return (
    host === "localhost" ||
    host.endsWith(".localhost") ||
    host === "::1" ||
    host === "0.0.0.0" ||
    /^127\.\d{1,3}\.\d{1,3}\.\d{1,3}$/.test(host)
  );
}

/** Whether an address points at this computer. An address that will not parse counts as one. */
export function isLoopbackUrl(url: string): boolean {
  try {
    return isLoopbackHostname(new URL(url).hostname);
  } catch {
    return true;
  }
}

/** The bare `https://` origin of an address, or null when it is not one. */
export function httpsOrigin(url: string | undefined): string | null {
  if (typeof url !== "string" || url === "") return null;
  try {
    const parsed = new URL(url);
    return parsed.protocol === "https:" ? parsed.origin : null;
  } catch {
    return null;
  }
}

/**
 * The first address a phone can actually reach among the candidates: the
 * compact QR redirect, then the plain file. A loopback address is never handed
 * to a phone, and an absent slot is skipped.
 */
export function phoneReachableUrl(...candidates: Array<string | undefined>): string | null {
  for (const candidate of candidates) {
    if (typeof candidate === "string" && candidate !== "" && !isLoopbackUrl(candidate)) {
      return candidate;
    }
  }
  return null;
}

/** The `neha://open` handoff the Desktop app answers after it is installed. */
export function desktopOpenHref(origin: string, options?: { action?: "add-computer" }): string {
  const base = `neha://open?origin=${encodeURIComponent(origin)}`;
  return options?.action === "add-computer" ? `${base}&action=add-computer` : base;
}

const ANDROID_OPEN_MAX_URI_LENGTH = 2048;
const EPHEMERAL_ANDROID_OPEN_PATH =
  /^\/(space-invite|invite|register|connect|login|setup|reset|device)(\/|$)/;
const RFC2396_ILLEGAL_URI_CHARS = /[[\]{}|^`\\<>"]/g;

function encodeRfc2396Segment(value: string): string {
  return value
    .replace(/%(?![0-9A-Fa-f]{2})/g, "%25")
    .replace(
      RFC2396_ILLEGAL_URI_CHARS,
      (char) => `%${char.charCodeAt(0).toString(16).toUpperCase().padStart(2, "0")}`,
    );
}

/**
 * The `neha://open?url=...` handoff the Android app answers after it is
 * installed. Matches `DeepLink.java` and `SpaceAddress.java` strictly: HTTPS
 * only, no credentials, no loopback, no `/__auth` paths, no `#fragment`,
 * RFC-2396-safe path/query, ephemeral auth/invite routes downgraded to the
 * bare origin, and capped at 2048 characters with fallback to the bare origin.
 */
export function androidOpenHref(pageUrl: string): string | null {
  if (typeof pageUrl !== "string" || pageUrl.trim() === "") return null;
  let parsed: URL;
  try {
    parsed = new URL(pageUrl);
  } catch {
    return null;
  }
  if (parsed.protocol !== "https:") return null;
  if (parsed.username !== "" || parsed.password !== "") return null;
  if (isLoopbackHostname(parsed.hostname)) return null;
  if (/^\/__auth(\/|$)/.test(parsed.pathname)) return null;

  const target =
    EPHEMERAL_ANDROID_OPEN_PATH.test(parsed.pathname) ||
    (parsed.pathname === "/" && parsed.search === "")
      ? parsed.origin
      : `${parsed.origin}${encodeRfc2396Segment(parsed.pathname)}${encodeRfc2396Segment(parsed.search)}`;

  const uri = `neha://open?url=${encodeURIComponent(target)}`;
  if (uri.length <= ANDROID_OPEN_MAX_URI_LENGTH) return uri;

  const originUri = `neha://open?url=${encodeURIComponent(parsed.origin)}`;
  return originUri.length <= ANDROID_OPEN_MAX_URI_LENGTH ? originUri : null;
}
