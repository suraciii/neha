// The deployment mode last learned from the Space's own configuration.
//
// The offline screen needs it after the Space stops answering, when the
// configuration cannot be read again. The mode is not sensitive, so a reload
// remembers it in this tab; a Space that never answered stays hosted, which is
// the only safe default.

const STORAGE_KEY = "neha.deploymentMode";

/** Records the mode a successful configuration read named. */
export function rememberDeploymentMode(mode: string | undefined): void {
  if (mode === undefined) return;
  try {
    sessionStorage.setItem(STORAGE_KEY, mode);
  } catch {
    // A browser that blocks storage keeps the hosted default.
  }
}

/** The mode this tab last read, or null when it never read one. */
export function lastKnownDeploymentMode(): string | null {
  try {
    return sessionStorage.getItem(STORAGE_KEY);
  } catch {
    return null;
  }
}
