// The shell's state: the signed-in account and the Space's configuration the
// Chat and settings surfaces read.

import type { Account, LabFlagView, Model, Provider, QuotaStatusResult } from "@/shared/api";

/** The last workspace read: the six startup lists commit together. */
export type WorkspaceRead = "opening" | "ready" | "failed";

/** Whether the Space's feature-flag snapshot has loaded or failed. */
export type FlagsStatus = "idle" | "ready" | "error";

export interface ShellState {
  account: Account | null;
  providers: Provider[];
  models: Model[];
  quotaStatus: QuotaStatusResult | null;
  featureFlags: Record<string, boolean>;
  labs: LabFlagView[];
  flagsStatus: FlagsStatus;
  busy: boolean;
  error: unknown | null;
  /** Whether the workspace's lists have been read at all. */
  workspace: WorkspaceRead;
  /** Whether the last workspace read failed, even after an earlier success. */
  readFailed: boolean;
  /** Whether the live record subscription reported an error. */
  syncError: boolean;
}

export function emptyShellState(): ShellState {
  return {
    account: null,
    providers: [],
    models: [],
    quotaStatus: null,
    featureFlags: {},
    labs: [],
    flagsStatus: "idle",
    busy: false,
    error: null,
    workspace: "opening",
    readFailed: false,
    syncError: false,
  };
}
