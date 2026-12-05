import type { Commands, VaultReplaceResult, VaultUpdate, VaultUpdateResult } from "@/shared/api";
import type { SettingsState } from "../store";

export interface VaultSectionDeps {
  commands: Commands;
  patch: (values: Partial<SettingsState>) => void;
  refreshVault: () => Promise<"ready" | "error" | "superseded">;
}

export function createVaultSection(deps: VaultSectionDeps) {
  const { commands, patch, refreshVault } = deps;

  // Every whole-Vault read goes through the shell's runtime, including record
  // events. The runtime exclusively publishes Vault status; Settings only
  // awaits the read so a newer event's loading state cannot be overwritten.
  async function refreshVaultRead(): Promise<void> {
    await refreshVault();
  }

  async function removeVaultEntry(entry: string): Promise<boolean> {
    patch({ managing: true, manageError: null });
    try {
      await commands.command("vault_remove", { entry });
      await refreshVaultRead();
      patch({ managing: false });
      return true;
    } catch (reason) {
      patch({ manageError: reason, managing: false });
      return false;
    }
  }

  async function updateVaultEntry(input: VaultUpdate): Promise<boolean> {
    patch({ managing: true, manageError: null });
    try {
      await commands.command<VaultUpdateResult>("vault_update", input);
      await refreshVaultRead();
      patch({ managing: false });
      return true;
    } catch (reason) {
      patch({ manageError: reason, managing: false });
      return false;
    }
  }

  async function replaceVaultValue(entry: string, value: string): Promise<boolean> {
    patch({ managing: true, manageError: null });
    try {
      await commands.command<VaultReplaceResult>("vault_replace", { entry, value });
      await refreshVaultRead();
      patch({ managing: false });
      return true;
    } catch (reason) {
      patch({ manageError: reason, managing: false });
      return false;
    }
  }

  return {
    refreshVaultRead,
    removeVaultEntry,
    updateVaultEntry,
    replaceVaultValue,
  };
}
