// The one "Get the app / Add to Home Screen" guidance surface, and the pure
// functions every touchpoint uses to decide whether to offer it.
import { lazy } from "solid-js";

export {
  type AndroidPairing,
  type AppConnectability,
  type AppConnectabilityInput,
  type AppDeploymentFacts,
  type BrowserInstall,
  type DesktopBlocker,
  resolveAppConnectability,
} from "./connectability";
export type { GetAppsDialogProps } from "./GetAppsDialog";

export const GetAppsDialog = lazy(() => import("./GetAppsDialog"));
export {
  type AppDownloadState,
  appDownloadStateFrom,
  type ClientDownloadSource,
  type ClientDownloadsView,
  desktopOpenHref,
  effectiveClientDownloads,
} from "./model";
export {
  type AppEntry,
  type AppGuide,
  type AppGuideBranch,
  type AppGuideInput,
  androidDownloadLink,
  type DownloadLink,
  getAppsEntry,
  hasDesktopOffer,
  type LoginPlatform,
  type LoginPlatformEntry,
  loginPlatformEntries,
  macDownloadLinks,
  type OtherDevice,
  releasesLink,
  resolveAppGuide,
  windowsDownloadLink,
} from "./presentation";
