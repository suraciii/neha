// What the native clients can reach from the page the reader is on.
//
// The matrix is decided here, as a pure function of the Deployment's facts,
// the page's own address, and the download state, so the dialog only renders
// what was answered. One rule runs through every row: a reader is never handed
// an address a client cannot connect to. A phone never sees `127.0.0.1`, and
// a plain-HTTP LAN address is never offered as a remote Space.

import {
  type AppDownloadState,
  androidOpenHref,
  effectiveClientDownloads,
  httpsOrigin,
  isLoopbackHostname,
  phoneReachableUrl,
} from "./model";

/** The Deployment facts the connectability reads; `DeploymentConfig` satisfies them. */
export interface AppDeploymentFacts {
  /** `local`, `standalone`, or `cluster`. Absent means Hosted, never Local. */
  deployment_mode?: string;
  /** `single_origin` or `subdomain`. */
  address_mode?: string;
  /** The external HTTPS origin a Local Space also serves. */
  external_origin?: string;
  /** The Control Plane's own origin. */
  root_origin: string;
  connect_enabled?: boolean;
  direct_access?: boolean;
}

export type DesktopBlocker = "local-loopback" | "plain-http-lan";
export type AndroidPairing = "connect" | "deployment-address" | "direct-access" | "unavailable";
export type BrowserInstall = "available" | "already-installed" | "needs-https" | "unsupported";

export interface AppConnectabilityInput {
  deployment: AppDeploymentFacts;
  downloads: AppDownloadState;
  location: { origin: string; protocol: string; hostname: string; href?: string };
  standalone: boolean;
  /** True inside a third-party in-app browser, which cannot add a Home Screen app. */
  inAppBrowser?: boolean;
}

export interface AppConnectability {
  /** The origin the Desktop app can open after it is installed; null means the handoff must not show. */
  desktopTargetOrigin: string | null;
  /** Why the Desktop app cannot be handed this page; null while it can, or while the handoff is simply off. */
  desktopBlocker: DesktopBlocker | null;
  /** The address the Android download QR encodes; null means no QR. */
  androidQrTarget: string | null;
  /** The `neha://open?url=...` handoff the Android app answers; null when unreachable or native clients are off. */
  androidOpenTarget: string | null;
  /** How the Android app joins this Deployment after it is installed. */
  androidPairing: AndroidPairing;
  /** Whether the browser itself can be installed as an app from this page. */
  browserInstall: BrowserInstall;
}

export function resolveAppConnectability(input: AppConnectabilityInput): AppConnectability {
  const { deployment, downloads, location } = input;
  const local = deployment.deployment_mode === "local";
  const https = location.protocol === "https:";
  const loopback = isLoopbackHostname(location.hostname);
  const externalOrigin = local ? httpsOrigin(deployment.external_origin) : null;
  const direct = deployment.direct_access === true;
  const connect = deployment.connect_enabled === true;
  const singleOrigin = deployment.address_mode === "single_origin";

  const browserInstall: BrowserInstall = input.standalone
    ? "already-installed"
    : input.inAppBrowser === true
      ? "unsupported"
      : https
        ? "available"
        : "needs-https";

  // The Operator turned native clients off: no download, no external link, no
  // handoff. The browser guidance above is all that remains.
  if (downloads.disabled) {
    return {
      desktopTargetOrigin: null,
      desktopBlocker: null,
      androidQrTarget: null,
      androidOpenTarget: null,
      androidPairing: "unavailable",
      browserInstall,
    };
  }

  // A native client can reach this Deployment only through a secure origin:
  // this page over HTTPS, or the external HTTPS origin a Local Space serves.
  const secureOrigin = https ? location.origin : externalOrigin;
  const reachable = secureOrigin !== null;
  const view = effectiveClientDownloads(downloads);

  // Hosted, or Local with Direct access: the phone downloads the app the
  // server resolved. Local with neither (loopback, plain LAN HTTP) offers the
  // app only when Direct access gives it a way in.
  const androidQrTarget =
    reachable || (local && direct)
      ? phoneReachableUrl(view?.android_qr_url, view?.android_apk)
      : null;

  const androidOpenTarget =
    input.inAppBrowser === true
      ? null
      : https
        ? androidOpenHref(location.href ?? location.origin)
        : secureOrigin !== null
          ? androidOpenHref(secureOrigin)
          : null;

  let androidPairing: AndroidPairing;
  if (!reachable && !(local && direct)) {
    androidPairing = "unavailable";
  } else if (local) {
    // A Local Space joins through Browser connect when it is on, and through
    // the direct code otherwise.
    androidPairing = connect ? "connect" : "direct-access";
  } else {
    // Single-origin Hosted and any Deployment with Browser connect pair in
    // Settings; a multi-Space Hosted Deployment without it takes the address.
    androidPairing = connect || singleOrigin ? "connect" : "deployment-address";
  }

  let desktopTargetOrigin: string | null = null;
  let desktopBlocker: DesktopBlocker | null = null;
  if (reachable) {
    desktopTargetOrigin = secureOrigin;
  } else if (local && !loopback) {
    // A Local Space read from another computer on the network: the client would
    // have to be handed this plain-HTTP address, which it refuses. Saying "this
    // computer only" here would be wrong, because the reader is not on it.
    desktopBlocker = "plain-http-lan";
  } else if (local) {
    // The desktop app runs a Local Space itself; there is nothing remote to
    // hand it on this computer, and Direct access is the phone's way in.
    desktopBlocker = "local-loopback";
  } else {
    // A plain-HTTP address on the network: the clients refuse it.
    desktopBlocker = "plain-http-lan";
  }

  return {
    desktopTargetOrigin,
    desktopBlocker,
    androidQrTarget,
    androidOpenTarget,
    androidPairing,
    browserInstall,
  };
}
