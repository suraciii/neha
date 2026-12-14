// The Console's browser addresses.
//
// One predicate decides whether a path belongs to the Console's own surface.
// The server uses the same shape to serve the Console shell, and the client
// uses it to decide whether an older entry must fall through to it.
export function isConsolePath(path: string): boolean {
  const normalized = path.replace(/\/+$/, "") || "/";
  return (
    normalized === "/console" ||
    normalized === "/console.html" ||
    normalized === "/host.html" ||
    normalized.startsWith("/console/")
  );
}

// The addresses earlier releases used for Console sections. They keep working:
// the shell redirects each one to its `/console/...` address.
export function isLegacyConsolePath(path: string): boolean {
  const normalized = path.replace(/\/+$/, "") || "/";
  return (
    normalized === "/admin" ||
    normalized.startsWith("/admin/") ||
    normalized === "/account" ||
    normalized === "/your-spaces"
  );
}

/** Whether `path` names the Console or an address an earlier release used. */
export function isConsoleAddress(path: string): boolean {
  return isConsolePath(path) || isLegacyConsolePath(path);
}
