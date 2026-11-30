// The shell's state: the signed-in account and the Space's configuration
// the setup and settings surfaces read.

import type { Account, Model, Provider } from "@/shared/api/wire";

export interface ShellState {
  account: Account | null;
  providers: Provider[];
  models: Model[];
  busy: boolean;
  error: unknown | null;
}

export function emptyShellState(): ShellState {
  return {
    account: null,
    providers: [],
    models: [],
    busy: false,
    error: null,
  };
}
