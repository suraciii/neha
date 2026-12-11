// The deployment mode last learned from the Space's own configuration.
//
// The offline screen needs it after the Space stops answering, when the
// configuration cannot be read again. The mode is not sensitive, so this
// browser remembers it across tabs and a cold start; a Space that never
// answered stays hosted, which is the only safe default.

const STORAGE_KEY = "neha.deploymentMode";

/** Records the mode a successful configuration read named. */
export function rememberDeploymentMode(mode: string | undefined): void {
  try {
    // The wire contract omits the mode for a Hosted Deployment. A successful
    // read is authoritative: it must clear a Local mode cached by an earlier
    // visit to the same origin, not leave it to answer later.
    if (mode === undefined || mode === "") {
      localStorage.removeItem(STORAGE_KEY);
      return;
    }
    localStorage.setItem(STORAGE_KEY, mode);
  } catch {
    // A browser that blocks storage keeps the hosted default.
  }
}

/** The mode this browser last read, or null when it never read one. */
export function lastKnownDeploymentMode(): string | null {
  try {
    return localStorage.getItem(STORAGE_KEY);
  } catch {
    return null;
  }
}
