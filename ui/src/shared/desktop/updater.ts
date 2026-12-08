// The desktop shell's update bridge. Only the trusted launcher and Spaces
// picker receive it; a Space page and the deployment root never do.
export type DesktopUpdateStatus =
  | "idle"
  | "checking"
  | "downloading"
  | "ready"
  | "installing"
  | "upToDate"
  | "error";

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
}

export interface DesktopUpdateResult {
  ok: boolean;
  supported?: boolean;
  status?: DesktopUpdateStatus;
  version?: string;
  confirmationRequired?: boolean;
  remoteSession?: boolean;
  reason?: DesktopUpdateReason;
  message?: string;
  error?: string;
}

export interface DesktopUpdaterBridge {
  state(): Promise<DesktopUpdateState>;
  check(): Promise<DesktopUpdateResult>;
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
