// What the Get Apps dialog shows on this page, decided before it renders.
//
// The environment answers name the one primary block (the reader's own
// device), the connectability answers say what the native clients may be
// handed, and this module turns both into the sections the dialog draws: the
// primary block, the other devices below it, and the quiet browser
// alternative. Nothing here reads the browser; the dialog hands everything in.

import type { MessageKey } from "@/shared/i18n";
import type { ClientEnvironment, MacArchitecture } from "@/shared/lib/browser";
import type { IconName } from "@/shared/ui/Icon";

import {
  type AppConnectability,
  type AppDeploymentFacts,
  resolveAppConnectability,
} from "./connectability";
import {
  type AppDownloadState,
  type ClientDownloadsView,
  effectiveClientDownloads,
  httpsOrigin,
  isLoopbackHostname,
} from "./model";

export type AppGuideBranch =
  | "ios-safari"
  | "ios-other"
  | "ios-installed"
  | "ios-desktop"
  | "macos"
  | "windows"
  | "android-browser"
  | "android-inapp"
  | "android-desktop"
  | "linux"
  | "other"
  | "desktop-shell"
  | "android-shell";

export type OtherDevice = "android" | "macos" | "windows" | "ios";

export type LoginPlatform = "macos" | "windows" | "android" | "ios";

export interface LoginPlatformEntry {
  platform: LoginPlatform;
  icon: IconName;
  label: MessageKey;
}

export interface AppGuideInput {
  env: ClientEnvironment;
  deployment: AppDeploymentFacts;
  downloads: AppDownloadState;
  location: { origin: string; protocol: string; hostname: string };
  /** Platform explicitly picked by the reader (for example from the login icon row). */
  initialPlatform?: LoginPlatform;
}

export interface AppGuide {
  /** The primary block: the reader's own device and shell. */
  branch: AppGuideBranch;
  connectability: AppConnectability;
  /** The downloads the Operator allows, or null when native clients are off. */
  downloads: ClientDownloadsView | null;
  /** The multi-Space Console root, which has no single Space to pin to a Home Screen. */
  consoleRoot: boolean;
  /** The other devices listed under the primary block, each with something to offer. */
  others: OtherDevice[];
  /** The quiet "install this page as an app" alternative under a desktop primary. */
  showBrowserAlternative: boolean;
  /** The Deployment address an Android app scans to add every Space; null when it does not apply. */
  deploymentAddress: string | null;
}

export interface DownloadLink {
  label: "apple-silicon" | "intel" | "windows" | "android" | "releases";
  href: string;
}

/** The macOS downloads in offer order: the reader's architecture first, the other one beside it. */
export function macDownloadLinks(
  view: ClientDownloadsView | null,
  architecture: MacArchitecture | null,
): { primary: DownloadLink; secondary: DownloadLink | null } | null {
  const arm64 = view?.macos_arm64;
  const intel = view?.macos_x64;
  if (arm64 === undefined && intel === undefined) return null;
  const silicon: DownloadLink | null =
    arm64 === undefined ? null : { label: "apple-silicon", href: arm64 };
  const x64: DownloadLink | null = intel === undefined ? null : { label: "intel", href: intel };
  // At least one link exists here, so the primary is always defined.
  const primary = silicon === null ? x64 : x64 === null ? silicon : null;
  if (primary !== null) {
    return { primary, secondary: null };
  }
  const intelFirst = architecture === "x64";
  return intelFirst
    ? { primary: x64 as DownloadLink, secondary: silicon }
    : { primary: silicon as DownloadLink, secondary: x64 };
}

/** The Windows installer download, when the Operator's source offers one. */
export function windowsDownloadLink(view: ClientDownloadsView | null): DownloadLink | null {
  return view?.windows_x64 ? { label: "windows", href: view.windows_x64 } : null;
}

/** The Android installer download: the file itself, or the compact redirect when that is all there is. */
export function androidDownloadLink(view: ClientDownloadsView | null): DownloadLink | null {
  const href = view?.android_apk ?? view?.android_qr_url;
  return href ? { label: "android", href } : null;
}

/** The human releases page, when the Operator's source names one. */
export function releasesLink(view: ClientDownloadsView | null): DownloadLink | null {
  return view?.releases_url ? { label: "releases", href: view.releases_url } : null;
}

/** Whether the device has something to offer: a package of its own, or the releases page beside it. */
export function hasDesktopOffer(
  view: ClientDownloadsView | null,
  platform: "macos" | "windows",
): boolean {
  return (
    (platform === "macos" ? macDownloadLinks(view, null) : windowsDownloadLink(view)) !== null ||
    releasesLink(view) !== null
  );
}

/** Whether any platform has an installer to download. The releases page alone does not count. */
function hasNativePackage(view: ClientDownloadsView | null): boolean {
  return (
    view !== null &&
    (androidDownloadLink(view) !== null ||
      macDownloadLinks(view, null) !== null ||
      windowsDownloadLink(view) !== null)
  );
}

/** The one entry every surface uses to open the Get Apps dialog. */
export interface AppEntry {
  label: MessageKey;
  icon: IconName;
}

/**
 * Whether a menu or bar offers the Get Apps dialog on this page, and what the
 * one entry is called. Inside a Neha shell only the other device's installer
 * counts, so a shell never offers itself again. Outside a shell, an installer
 * or a page the browser can install as an app keeps the entry; iOS Safari
 * names the Home Screen step instead, since that is what the reader came for.
 */
export function getAppsEntry(env: ClientEnvironment, guide: AppGuide): AppEntry | null {
  if (env.inNehaAndroidApp) return null;
  const androidOffered =
    androidDownloadLink(guide.downloads) !== null || guide.connectability.androidQrTarget !== null;
  if (env.inNehaDesktopApp) {
    return androidOffered ? { label: "clientApps.mobile", icon: "smartphone" } : null;
  }
  if (env.platform === "ios" && !env.standalone) {
    return { label: "clientApps.ios.safariTitle", icon: "share-ios" };
  }
  return hasNativePackage(guide.downloads) ||
    releasesLink(guide.downloads) !== null ||
    guide.connectability.browserInstall === "available"
    ? { label: "clientApps.title", icon: "app-download" }
    : null;
}

/**
 * The monochrome platform icons shown under the desktop login form. Each entry
 * represents a client this deployment actually serves so a reader never clicks
 * an icon only to meet an empty card; deployments that offer only a releases
 * link or browser install return an empty list and keep the single text link.
 */
export function loginPlatformEntries(
  downloads: AppDownloadState,
  location: { hostname: string },
  env: ClientEnvironment,
): LoginPlatformEntry[] {
  if (env.inNehaAndroidApp) return [];
  const view = effectiveClientDownloads(downloads);
  if (!hasNativePackage(view)) return [];

  const entries: LoginPlatformEntry[] = [];
  if (!env.inNehaDesktopApp && macDownloadLinks(view, null) !== null) {
    entries.push({
      platform: "macos",
      icon: "platform-apple",
      label: "clientApps.login.platform.macos",
    });
  }
  if (!env.inNehaDesktopApp && windowsDownloadLink(view) !== null) {
    entries.push({
      platform: "windows",
      icon: "platform-windows",
      label: "clientApps.login.platform.windows",
    });
  }
  if (androidDownloadLink(view) !== null) {
    entries.push({
      platform: "android",
      icon: "platform-android",
      label: "clientApps.login.platform.android",
    });
  }
  if (!isLoopbackHostname(location.hostname)) {
    entries.push({
      platform: "ios",
      icon: "smartphone",
      label: "clientApps.login.platform.ios",
    });
  }
  return entries;
}

const BRANCH_BROWSER_ALTERNATIVE: ReadonlySet<AppGuideBranch> = new Set([
  "macos",
  "windows",
  "linux",
]);

export function resolveAppGuide(input: AppGuideInput): AppGuide {
  const { env, deployment, downloads, location, initialPlatform } = input;
  const connectability = resolveAppConnectability({
    deployment,
    downloads,
    location,
    standalone: env.standalone,
    inAppBrowser: env.inAppBrowser,
  });
  const view = effectiveClientDownloads(downloads);
  const native = view !== null;

  const androidOffered =
    native && (connectability.androidQrTarget !== null || androidDownloadLink(view) !== null);

  let branch: AppGuideBranch;
  if (initialPlatform === "macos" && !env.inNehaDesktopApp && hasDesktopOffer(view, "macos")) {
    branch = "macos";
  } else if (
    initialPlatform === "windows" &&
    !env.inNehaDesktopApp &&
    hasDesktopOffer(view, "windows")
  ) {
    branch = "windows";
  } else if (initialPlatform === "android" && !env.inNehaAndroidApp && androidOffered) {
    branch =
      env.platform === "android"
        ? env.inAppBrowser
          ? "android-inapp"
          : "android-browser"
        : "android-desktop";
  } else if (initialPlatform === "ios") {
    branch =
      env.platform === "ios"
        ? env.standalone
          ? "ios-installed"
          : env.iosSafari
            ? "ios-safari"
            : "ios-other"
        : "ios-desktop";
  } else if (env.inNehaDesktopApp) {
    branch = "desktop-shell";
  } else if (env.inNehaAndroidApp) {
    branch = "android-shell";
  } else {
    switch (env.platform) {
      case "ios":
        branch = env.standalone ? "ios-installed" : env.iosSafari ? "ios-safari" : "ios-other";
        break;
      case "macos":
        // A desktop primary only exists when this Deployment actually serves a
        // macOS package (or its releases page); otherwise the browser-install
        // branch carries the reader, with no empty desktop card.
        branch = hasDesktopOffer(view, "macos") ? "macos" : "other";
        break;
      case "windows":
        branch = hasDesktopOffer(view, "windows") ? "windows" : "other";
        break;
      case "android":
        branch = env.inAppBrowser ? "android-inapp" : "android-browser";
        break;
      case "linux":
        branch = "linux";
        break;
      default:
        branch = "other";
    }
  }

  // The other-device blocks exist to carry a download of their own. A
  // releases page alone is already the primary action for this reader, and
  // an empty "Windows" heading would name a device with nothing to open.
  const macosOffered = native && macDownloadLinks(view, null) !== null;
  const windowsOffered = native && windowsDownloadLink(view) !== null;
  const desktopOthers: OtherDevice[] = [
    ...(androidOffered ? ["android" as const] : []),
    ...(macosOffered ? ["macos" as const] : []),
    ...(windowsOffered ? ["windows" as const] : []),
  ];

  // A phone never scans its own screen, so the Android sections skip the QR
  // wherever the primary block already is the phone.
  let others: OtherDevice[];
  switch (branch) {
    case "ios-safari":
    case "ios-other":
    case "ios-installed":
      others = desktopOthers;
      break;
    case "ios-desktop":
      others = env.inNehaDesktopApp ? (androidOffered ? ["android"] : []) : desktopOthers;
      break;
    case "macos":
      others = [...desktopOthers.filter((device) => device !== "macos"), "ios"];
      break;
    case "windows":
      others = [...desktopOthers.filter((device) => device !== "windows"), "ios"];
      break;
    case "android-browser":
    case "android-inapp":
      // A phone does not scan its own screen, and this reader is the phone.
      others = desktopOthers.filter((device) => device !== "android");
      break;
    case "android-desktop":
      others = env.inNehaDesktopApp
        ? ["ios"]
        : [...desktopOthers.filter((device) => device !== "android"), "ios"];
      break;
    case "android-shell":
      // Inside the app the reader is on Android already, so the remaining
      // devices are the desktops and the other phone they might also install on.
      others = [...desktopOthers.filter((device) => device !== "android"), "ios"];
      break;
    case "linux":
    case "other":
      others = [...desktopOthers, "ios"];
      break;
    case "desktop-shell":
      // The primary block already names the Android app and its code; the
      // remaining device is the phone the shell cannot install for itself.
      others = ["ios"];
      break;
  }

  const consoleRoot =
    deployment.address_mode === "subdomain" &&
    deployment.root_origin.replace(/\/+$/, "") === location.origin;
  // A multi-Space deployment takes one code for every Space, so the address
  // is always the deployment's root — on a Space page too, not this Space's
  // own origin. A SingleOrigin deployment has only the one origin.
  const deploymentAddress =
    connectability.androidPairing === "deployment-address" && location.protocol === "https:"
      ? deployment.address_mode === "subdomain"
        ? (httpsOrigin(deployment.root_origin) ?? location.origin)
        : location.origin
      : null;

  return {
    branch,
    connectability,
    downloads: view,
    consoleRoot,
    others,
    showBrowserAlternative:
      connectability.browserInstall === "available" && BRANCH_BROWSER_ALTERNATIVE.has(branch),
    deploymentAddress,
  };
}
