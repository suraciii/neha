// Turning a desktop shell's refusal into the reader's own language.
//
// The main process keeps its English sentence for older renderers and
// diagnostics, and adds an optional stable `code` (with non-sensitive `params`)
// beside it. A page maps a known code to its localized copy and falls back to
// its own localized message for an unknown code or an older shell that sends
// none. The raw `message` and `warning` text are deliberately never read here:
// a shell from before the codes can only be explained by the page's fallback.

import { type MessageKey, t } from "@/shared/i18n";
import type { DesktopMessageParams } from "./spaces";

// A refusal as the helper reads it. Other fields a result carries (notably the
// raw `message`) are deliberately not read.
export interface DesktopErrorResult {
  code?: string;
  params?: DesktopMessageParams;
}

// A saved-but-warned answer as the helper reads it; the raw `warning` is not
// read.
export interface DesktopWarningResult {
  warningCode?: string;
  warningParams?: DesktopMessageParams;
}

// Every fixed refusal and saved-warning code the shell sends, paired with the
// copy that explains it. A code absent here is one this page does not know, so
// the caller's own localized fallback describes it.
const ERROR_KEYS: Record<string, MessageKey> = {
  "remote_access.mode_invalid": "desktop.remoteAccess.failed",
  "remote_access.port_invalid": "desktop.remoteAccess.portError",
  "remote_access.trusted_proxies_invalid": "desktop.remoteAccess.proxiesError",
  "remote_access.direct_relay_invalid": "desktop.remoteAccess.directRelay.urlError",
  "remote_access.direct_ca_invalid": "desktop.remoteAccess.directRelay.caError",
  "remote_access.relay_url_invalid": "desktop.remoteAccess.relayUrlError",
  "remote_access.origin_invalid": "desktop.remoteAccess.originError",
  "remote_access.token_invalid": "desktop.remoteAccess.relayTokenInvalid",
  "remote_access.token_empty": "desktop.remoteAccess.relayTokenError",
  "remote_access.token_conflict": "desktop.remoteAccess.failed",
  "remote_access.token_missing": "desktop.remoteAccess.relayTokenError",
  "remote_access.token_unreadable": "desktop.remoteAccess.relayTokenError",
  "remote_access.relay_changed": "desktop.remoteAccess.relayTokenChanged",
  "remote_access.token_save_failed": "desktop.remoteAccess.tokenSaveFailed",
  "remote_access.token_remove_failed": "desktop.remoteAccess.tokenRemoveFailed",
  "remote_access.save_failed": "desktop.remoteAccess.failed",
  "remote_access.forbidden": "desktop.remoteAccess.failed",
  "pairing.remote_off": "desktop.remoteAccess.pairingRemoteOff",
  "pairing.relay_unavailable": "desktop.remoteAccess.pairingRelayUnavailable",
  "pairing.local_not_running": "desktop.remoteAccess.pairingLocalNotRunning",
  "pairing.open_failed": "desktop.remoteAccess.pairingFailed",
  "pairing.launcher_failed": "desktop.remoteAccess.pairingFailed",
  "pairing.local_unavailable": "desktop.remoteAccess.pairingFailed",
  "pairing.forbidden": "desktop.remoteAccess.pairingFailed",
  "desktop_power.invalid": "desktop.power.saveFailed",
  "desktop_power.save_failed": "desktop.power.saveFailed",
  "desktop_power.forbidden": "desktop.power.saveFailed",
  "spaces.add.browser_failed": "spaces.add.browserFailed",
  "spaces.add.failed": "spaces.add.failed",
  "spaces.remove.local": "spaces.remove.local",
  "spaces.remove.not_saved": "spaces.remove.notSaved",
  "spaces.remove.cleanup_failed": "spaces.remove.cleanupFailed",
  "spaces.rename.local": "spaces.rename.local",
  "spaces.root.missing": "spaces.root.missing",
  "spaces.root.open_failed": "spaces.add.yourSpacesFailed",
  // `local.start_failed` is intentionally absent: the recovery page and the
  // Space chooser explain the same refusal with their own fallback copy.
  "local_recovery.no_refusal": "desktop.recovery.failed",
  "local_recovery.no_backup": "desktop.recovery.failed",
  "local_recovery.stop_failed": "desktop.recovery.failed",
  "local_recovery.host_backup_missing": "desktop.recovery.hostBackupMissing",
  "local_recovery.restore_failed": "desktop.recovery.failed",
  "local_recovery.still_refused": "desktop.recovery.stillRefused",
  "local_recovery.start_failed": "desktop.recovery.startFailed",
  "local_recovery.install_pending": "desktop.recovery.installPending",
  "local_recovery.backup_changed": "desktop.recovery.backupChanged",
  "local_recovery.scope_changed": "desktop.recovery.scopeChanged",
  "local_recovery.forbidden": "desktop.recovery.failed",
  "local_recovery.logs_failed": "desktop.recovery.logsFailed",
};

const WARNING_KEYS: Record<string, MessageKey> = {
  "remote_access.start_warning_port_in_use": "desktop.remoteAccess.portInUse",
  "remote_access.start_warning_failed": "desktop.remoteAccess.startFailed",
};

// Only string and number values ever reach interpolation: nothing structured,
// and never a raw error object or path the shell may have carried.
function messageParams(value: unknown): DesktopMessageParams | undefined {
  if (typeof value !== "object" || value === null || Array.isArray(value)) return undefined;
  const params: DesktopMessageParams = {};
  for (const [name, entry] of Object.entries(value)) {
    if (typeof entry === "string" || typeof entry === "number") params[name] = entry;
  }
  return Object.keys(params).length === 0 ? undefined : params;
}

function localized(
  table: Record<string, MessageKey>,
  code: unknown,
  params: unknown,
  fallbackKey: MessageKey,
): string {
  // A code is a lookup key, never a property of the mapping's prototype:
  // `toString`, `constructor`, or `__proto__` must fall back like any other
  // unknown code instead of matching an inherited member.
  const mapped = typeof code === "string" && Object.hasOwn(table, code) ? table[code] : undefined;
  return t(mapped ?? fallbackKey, messageParams(params));
}

/**
 * The localized sentence for a desktop refusal. A known `code` selects its
 * exact copy; an unknown or missing one (an older shell) uses the caller's
 * localized fallback. The shell's raw `message` is never read or repeated.
 */
export function desktopErrorMessage(
  result: object | null | undefined,
  fallbackKey: MessageKey,
): string {
  const { code, params } = (result ?? {}) as DesktopErrorResult;
  return localized(ERROR_KEYS, code, params, fallbackKey);
}

/**
 * The localized sentence for a saved-but-warned answer. A known `warningCode`
 * selects its exact copy; an unknown or missing one (an older shell) uses the
 * caller's localized fallback. The shell's raw `warning` is never read.
 */
export function desktopWarningMessage(
  result: object | null | undefined,
  fallbackKey: MessageKey,
): string {
  const { warningCode, warningParams } = (result ?? {}) as DesktopWarningResult;
  return localized(WARNING_KEYS, warningCode, warningParams, fallbackKey);
}
