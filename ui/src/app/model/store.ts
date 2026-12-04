// The shell's state: the signed-in account and the Space's configuration
// the setup and settings surfaces read.

import type { Account, Model, Provider } from "@/shared/api";

/** The last workspace read: the six startup lists commit together. */
export type WorkspaceRead = "opening" | "ready" | "failed";

export interface ShellState {
  account: Account | null;
  providers: Provider[];
  models: Model[];
  busy: boolean;
  error: unknown | null;
  /** Whether the workspace's lists have been read at all. */
  workspace: WorkspaceRead;
  /** Whether the last workspace read failed, even after an earlier success. */
  readFailed: boolean;
}

export function emptyShellState(): ShellState {
  return {
    account: null,
    providers: [],
    models: [],
    busy: false,
    error: null,
    workspace: "opening",
    readFailed: false,
  };
}
