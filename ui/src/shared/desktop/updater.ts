// The desktop shell's update bridge. Only the trusted launcher and Spaces
// picker receive it; a Space page and the deployment root never do.
export type DesktopUpdateStatus =
  "idle" | "checking" | "available" | "downloading" | "ready" | "installing" | "upToDate" | "error";

export type DesktopUpdateTrack = "release" | "nightly";

export type DesktopUpdateReason =
  | "development"
  | "nightly"
  | "unsupported"
  | "cleanup-timeout"
  | "backup-failed"
  | "install-failed"
  | "install-timeout"
  | "installer-missing"
  | "check-failed"
  | "download-failed"
  | "verification-failed"
  | "update-in-progress"
  | "auto-install-busy"
  | null;

export interface DesktopUpdateState {
  status: DesktopUpdateStatus;
  currentVersion: string;
  availableVersion: string | null;
  progress: number;
  dismissedVersion: string | null;
  manual: boolean;
  error: string | null;
  releaseUrl: string;
  supported: boolean;
  reason: DesktopUpdateReason;
  /** Release builds update from GitHub Releases; Nightly builds from the official Nightly feed. */
  track: DesktopUpdateTrack;
  /** The Nightly run number shown in copy, or null for Release/development builds. */
  nightlyRun: number | null;
  /** Legacy persisted Beta preference from the shell; the footer no longer shows a Beta switch. */
  receiveBeta: boolean;
  /** Whether this computer installs updates automatically when idle. */
  autoInstall: boolean;
  /** The version whose automatic install failed, when the breaker holds one. */
  autoInstallFailedVersion: string | null;
  /** Why an automatic install is paused, when it is. */
  autoInstallBlockedReason: "permission" | "failed" | null;
}

export interface DesktopUpdateResult {
  ok: boolean;
  supported?: boolean;
  status?: DesktopUpdateStatus;
  version?: string;
  confirmationRequired?: boolean;
  remoteSession?: boolean;
  reason?: DesktopUpdateReason;
  autoInstall?: boolean;
  message?: string;
  error?: string;
}

export interface DesktopUpdaterBridge {
  state(): Promise<DesktopUpdateState>;
  check(): Promise<DesktopUpdateResult>;
  // A Beta is offered first; the User chooses when to download it.
  download(): Promise<DesktopUpdateResult>;
  setReceiveBeta(enabled: boolean): Promise<DesktopUpdateResult>;
  setAutoInstall(enabled: boolean): Promise<DesktopUpdateResult>;
  // The first press can ask for confirmation when local services are running.
  install(confirmed?: boolean): Promise<DesktopUpdateResult>;
  dismiss(): Promise<DesktopUpdateResult>;
  openReleaseNotes(): Promise<DesktopUpdateResult>;
  onChanged(callback: (state: DesktopUpdateState) => void): () => void;
}

declare global {
  interface Window {
    nehaUpdater?: DesktopUpdaterBridge;
  }
}

export function desktopUpdaterBridge(): DesktopUpdaterBridge | null {
  return window.nehaUpdater ?? null;
}
