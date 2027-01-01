// The desktop shell's update state machine.
//
// This module owns the update lifecycle and the small, separate dismissal file.
// Electron and electron-updater are loaded only by `createDesktopUpdater`, so the
// state machine can run under node --test with a fake updater, filesystem, clock,
// and shutdown orchestration.
const { createHash, randomBytes } = require("node:crypto");
const { renameWithRetry } = require("./rename-file");
const { spaceEndpoints } = require("./generated/endpoints");
const { messages: desktopMessages } = require("./i18n");
const FIRST_CHECK_MS = 20_000;
const CHECK_INTERVAL_MS = 12 * 60 * 60 * 1000;
const NIGHTLY_CHECK_INTERVAL_MS = 6 * 60 * 60 * 1000;
const AUTO_INSTALL_POLL_MS = 60_000;
const AUTO_INSTALL_STARTUP_GRACE_MS = 10 * 60 * 1000;
const AUTO_INSTALL_IDLE_SECONDS = 600;
const RESUME_CHECK_DELAY_MS = 30_000;
const CLEANUP_TIMEOUT_MS = 40_000;
const INSTALL_WATCHDOG_MS = 15_000;
const ACK_TIMEOUT_MS = 1_500;
const IDLE_POLL_MS = 5_000;
const IDLE_POLL_LIMIT = 120;
const PENDING_UPDATE_FILE = "desktop-update-pending.json";
const PENDING_UPDATE_TTL_MS = 5 * 60 * 1000;
const PERMISSION_REQUIRED_MESSAGE =
  "Installation directory requires administrator permission; click Restart to Update on this computer.";
const IDLE_TIMEOUT_MESSAGE =
  "This computer stayed busy for 10 minutes; the update is ready. Restart to Update when it is idle.";
const RELEASES_URL = "https://github.com/suraciii/neha/releases";
const NIGHTLY_COMMITS_URL = "https://github.com/suraciii/neha/commits/main";
// Unsigned Nightly builds carry no app-update.yml feed URL, so their fallback
// link points at the documented release-channels section instead.
const NIGHTLY_CHANNEL_URL =
  "https://github.com/suraciii/neha/blob/main/docs/install.md#release-channels";
const UPDATE_FILE = "desktop-update.json";
const BACKUP_META_FILE = "backup-meta.json";
// Space directories are named by their stable id. Import staging directories
// (`<id>.import-<nonce>`) sit beside them and are never backup sources.
const SPACE_ID_PATTERN = /^[A-Za-z0-9_-]{1,128}$/;

/** @typedef {number[]} VersionParts */
/** @typedef {{ status: string, currentVersion: string, availableVersion: string | null, progress: number, dismissedVersion: string | null, receiveBeta: boolean, autoInstall: boolean, autoInstallFailedVersion: string | null, autoInstallBlockedReason: "permission" | "failed" | null, manual: boolean, error: unknown, releaseUrl: string, supported: boolean, reason: string | null, track: "nightly" | "release", nightlyRun: number | null }} UpdaterState */
/** @typedef {{ manual: boolean, superseded: boolean, keepReady: boolean, candidate: any, downloadedFile: string | null, previousStatus: string, previousAvailableVersion: string | null, previousProgress: number, previousReleaseUrl: string, promise: Promise<any> }} CheckTask */
/** @typedef {{ stage: "queued" | "waiting_for_idle" | "downloading" | "verifying" | "installing" | "restarting" | "succeeded" | "rolled_back" | "failed", progress_pct: number | null, message: string | null }} UpdateProgress */
/** @typedef {{ progress?: (update: UpdateProgress) => void, waitForDesktopUpdateAck?: (requestId: string, timeoutMs?: number) => Promise<unknown> | unknown }} UpdaterHooks */
/** @typedef {{ failure: Promise<unknown>, fail: (error: unknown) => void, installStarted: boolean, watchdogTimer: any, exitController: AbortController | null, source: string | null, promise: Promise<any> }} InstallTask */
/** @typedef {{ fs?: any, path?: any, electron?: any, loadElectron?: () => any, app?: any, env?: NodeJS.ProcessEnv, userDataDir?: () => string, spaceHome?: () => string, quiesce?: () => Promise<any>, cleanup?: () => Promise<any>, getQuitState?: () => any, setQuitState?: (next: any) => void, onInstallAborted?: (error: unknown) => void, waitForInstallExit?: (signal: AbortSignal) => Promise<any>, localState?: () => any, shouldBackupDatabase?: () => boolean, log?: (message: string, detail?: unknown) => void, openExternal?: (url: string) => Promise<any>, timers?: any, backupRenameAttempts?: number, sleep?: (ms: number) => Promise<any>, support?: any, currentVersion?: string, autoUpdater?: any, electronAutoUpdater?: any, logger?: any, now?: () => number, powerMonitor?: any, notifyAutoInstall?: (kind: "permission" | "failed", version: string | null) => void, initialPending?: unknown, locale?: unknown, appName?: string, [key: string]: any }} UpdaterOptions */

const STATUS = Object.freeze({
  IDLE: "idle",
  CHECKING: "checking",
  // A Beta update the shell will not download without the User's action.
  AVAILABLE: "available",
  DOWNLOADING: "downloading",
  READY: "ready",
  INSTALLING: "installing",
  UP_TO_DATE: "upToDate",
  ERROR: "error",
});

/**
 * @param {unknown} value
 * @returns {VersionParts | null}
 */
function parseVersion(value) {
  const match = /^v?(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-beta\.(0|[1-9]\d*))?$/.exec(
    String(value ?? ""),
  );
  if (!match) return null;
  const parts = match.slice(1, 4).map(Number);
  if (match[4] !== undefined) parts.push(Number(match[4]));
  return parts.every(Number.isSafeInteger) ? parts : null;
}

/**
 * Parses a Nightly desktop version (`0.0.<run>-ci.g<sha7>`).
 * Strict: no leading `v`, no leading zeros, lowercase hex, 7-12 characters.
 * @param {unknown} value
 * @returns {{ run: number, sha: string } | null}
 */
function parseNightlyVersion(value) {
  if (typeof value !== "string") return null;
  const match = /^0\.0\.([1-9]\d*)-ci\.g([0-9a-f]{7,12})$/.exec(value);
  if (!match || match[0] !== value) return null;
  const run = Number(match[1]);
  if (!Number.isSafeInteger(run)) return null;
  return { run, sha: match[2] };
}

/** The canonical text of a parsed version, with a leading `v` dropped.
 * @param {VersionParts} parts
 * @returns {string}
 */
function formatVersion(parts) {
  const base = parts.slice(0, 3).join(".");
  return parts.length === 4 ? `${base}-beta.${parts[3]}` : base;
}

/**
 * @param {unknown} value
 * @returns {boolean}
 */
function isPrereleaseVersion(value) {
  const parsed = parseVersion(value);
  return parsed !== null && parsed.length === 4;
}

/** A strict SemVer comparison: -1, 0, 1, or null for an invalid version.
 * @param {unknown} left
 * @param {unknown} right
 * @returns {-1 | 0 | 1 | null}
 */
function compareVersions(left, right) {
  const a = parseVersion(left);
  const b = parseVersion(right);
  if (a === null || b === null) return null;
  for (let index = 0; index < 3; index += 1) {
    if (a[index] < b[index]) return -1;
    if (a[index] > b[index]) return 1;
  }
  const aBeta = a.length === 4;
  const bBeta = b.length === 4;
  if (aBeta !== bBeta) return aBeta ? -1 : 1;
  if (!aBeta) return 0;
  if (a[3] < b[3]) return -1;
  if (a[3] > b[3]) return 1;
  return 0;
}

/**
 * @param {unknown} remoteVersion
 * @param {unknown} currentVersion
 * @returns {boolean}
 */
function isNewerVersion(remoteVersion, currentVersion) {
  return compareVersions(remoteVersion, currentVersion) === 1;
}

/**
 * @param {unknown} version
 * @returns {string}
 */
function releaseUrlFor(version) {
  const normalized = String(version ?? "").replace(/^v/, "");
  return normalized ? `${RELEASES_URL}/tag/v${normalized}` : RELEASES_URL;
}

/**
 * @param {unknown} error
 * @returns {string}
 */
function errorMessage(error) {
  const failure = /** @type {{ message?: unknown }} */ (error);
  return failure?.message ? String(failure.message) : String(error);
}

/** Hashes a downloaded installer without holding the whole package in memory.
 * @param {string} file
 * @param {any} filesystem
 * @returns {Promise<string>}
 */
async function sha256File(file, filesystem) {
  const hash = createHash("sha256");
  // Wait for async iteration (and underlying stream close) rather than `"end"`
  // so Windows releases the file handle before callers overwrite or delete it.
  for await (const chunk of filesystem.createReadStream(file)) {
    hash.update(chunk);
  }
  return hash.digest("hex");
}

/**
 * Whether a Space-feed failure is permanent for the current short-lived ticket
 * (auth/expiry, missing, or bad request), so retrying with the same Space feed
 * cannot succeed.
 * @param {unknown} error
 * @returns {boolean}
 */
function isNonRetryableSpaceFeedError(error) {
  const status = Number(/** @type {{ statusCode?: unknown }} */ (error)?.statusCode);
  if (status === 400 || status === 401 || status === 403 || status === 404 || status === 410) {
    return true;
  }
  return /\b(?:http(?:error)?[:/ ]+(?:\d\.\d\s+)?|status(?:code)?[ =:]+)(?:400|401|403|404|410)\b/i.test(
    errorMessage(error),
  );
}

/**
 * A Stable app before its first Stable release, or any app before its first
 * release, sees a missing latest feed. That is "no update", not a failure.
 * @param {unknown} error
 * @returns {boolean}
 */
function isNoPublishedRelease(error) {
  if (error === null || typeof error !== "object") return false;
  const failure = /** @type {{ statusCode?: unknown, code?: unknown }} */ (error);
  if (failure.statusCode === 404) return true;
  const code = String(failure.code ?? "");
  if (
    code === "ERR_UPDATER_LATEST_VERSION_NOT_FOUND" ||
    code === "ERR_UPDATER_NO_PUBLISHED_VERSIONS" ||
    code === "ERR_UPDATER_CHANNEL_FILE_NOT_FOUND"
  ) {
    return true;
  }
  const text = `${code} ${errorMessage(error)}`;
  return /latest version not found|no published versions|http[^ ]* ?404|status(?:code)?[ =:]+404/i.test(
    text,
  );
}

/**
 * Minimal top-level YAML scalar reader for electron-builder's app-update.yml.
 * Returns null for a line it cannot read so a malformed file fails closed.
 * @param {unknown} content
 * @returns {Record<string, string> | null}
 */
function parseAppUpdateConfig(content) {
  if (typeof content !== "string") return null;
  /** @type {Record<string, string>} */
  const config = Object.create(null);
  for (const rawLine of content.split(/\r?\n/)) {
    const trimmed = rawLine.trim();
    if (trimmed === "" || trimmed.startsWith("#")) continue;
    // Nested mappings are irrelevant to provider/url and never produced by
    // electron-builder's app-update.yml.
    if (/^\s/.test(rawLine)) continue;
    const match = /^([A-Za-z0-9_-]+):(?:\s+(.*))?$/.exec(rawLine);
    if (!match) return null;
    const key = match[1];
    let value = (match[2] ?? "").trim();
    if (value === "") {
      config[key] = "";
      continue;
    }
    if (value.startsWith('"')) {
      if (!value.endsWith('"') || value.length < 2) return null;
      try {
        const parsed = JSON.parse(value);
        if (typeof parsed !== "string") return null;
        config[key] = parsed;
      } catch {
        return null;
      }
      continue;
    }
    if (value.startsWith("'")) {
      if (!value.endsWith("'") || value.length < 2) return null;
      config[key] = value.slice(1, -1).replace(/''/g, "'");
      continue;
    }
    const comment = value.search(/\s#/);
    if (comment >= 0) value = value.slice(0, comment).trim();
    config[key] = value;
  }
  return config;
}

/**
 * Whether an app-update.yml config is the official Nightly generic feed:
 * `provider: generic` with a clean https URL (no credentials, query, or
 * fragment).
 * @param {Record<string, string> | null} config
 * @returns {boolean}
 */
function isNightlyFeedConfig(config) {
  if (
    config === null ||
    typeof config !== "object" ||
    Array.isArray(config) ||
    config.provider !== "generic"
  ) {
    return false;
  }
  const rawUrl = config.url;
  if (typeof rawUrl !== "string" || rawUrl === "" || /[?#]/.test(rawUrl)) return false;
  let parsed;
  try {
    parsed = new URL(rawUrl);
  } catch {
    return false;
  }
  if (parsed.protocol !== "https:") return false;
  if (parsed.username !== "" || parsed.password !== "") return false;
  if (parsed.search !== "" || parsed.hash !== "") return false;
  return parsed.hostname !== "";
}

/**
 * @param {unknown} resourcesPath
 * @param {any} filesystem
 * @param {any} pathModule
 * @returns {Record<string, string> | null}
 */
function readNightlyFeedConfig(resourcesPath, filesystem, pathModule) {
  if (typeof resourcesPath !== "string" || resourcesPath === "") return null;
  try {
    const file = pathModule.join(resourcesPath, "app-update.yml");
    if (!filesystem.existsSync(file)) return null;
    if (typeof filesystem.statSync === "function" && !filesystem.statSync(file).isFile()) {
      return null;
    }
    return parseAppUpdateConfig(filesystem.readFileSync(file, "utf8"));
  } catch {
    return null;
  }
}

/**
 * @param {{ isPackaged?: boolean, getVersion?: () => string }} app
 * @param {NodeJS.ProcessEnv} env
 * @param {{ isDev?: boolean } | null} [identity]
 * @param {{ fs?: any, path?: any, resourcesPath?: string }} [options]
 */
function buildSupport(app, env, identity = null, options = {}) {
  if (app.isPackaged !== true || identity?.isDev === true) {
    return { supported: false, reason: "development" };
  }
  const version = String(app.getVersion?.() ?? "0.0.0");
  const channel = String(env.NEHA_DESKTOP_UPDATE_CHANNEL ?? "").toLowerCase();
  // A channel nobody serves needs its own explanation.
  if (channel !== "" && channel !== "stable" && channel !== "beta" && channel !== "nightly") {
    return { supported: false, reason: "unsupported", channel };
  }
  // Nightly builds carry 0.0.<run>-ci.g<sha7>. They auto-update only when the
  // packaged app ships a generic https app-update.yml; an unsigned macOS
  // build, a github-provider fallback, or an unpackaged run fails closed.
  const nightlyVersion = parseNightlyVersion(version);
  if (channel === "nightly" || nightlyVersion !== null) {
    if (nightlyVersion === null) {
      return { supported: false, reason: "nightly" };
    }
    const filesystem = options.fs ?? require("node:fs");
    const pathModule = options.path ?? require("node:path");
    const resourcesPath = options.resourcesPath ?? process.resourcesPath;
    const config = readNightlyFeedConfig(resourcesPath, filesystem, pathModule);
    if (isNightlyFeedConfig(config)) {
      return { supported: true, reason: null, track: "nightly" };
    }
    return { supported: false, reason: "nightly" };
  }
  // Release packaging injects the workspace CalVer version (Stable or Beta).
  // The 0.0.0 placeholder and any version the parser does not know are
  // development builds.
  const parsed = parseVersion(version);
  if (version === "0.0.0" || parsed === null) {
    return { supported: false, reason: "nightly" };
  }
  return { supported: true, reason: null };
}

/**
 * @param {unknown} reason
 * @param {unknown} [version]
 * @returns {string}
 */
function unsupportedMessage(reason, version = null) {
  if (reason === "development") {
    return "This is a development build. Automatic updates are unavailable.";
  }
  if (reason === "unsupported") {
    return "This build does not support automatic updates.";
  }
  if (parseNightlyVersion(version) !== null) {
    return "Unsigned Nightly builds do not update automatically.";
  }
  return "This is a development build. Automatic updates are unavailable.";
}

/**
 * The official publish configuration this app packages with, preferring a
 * packaged generic HTTPS `app-update.yml` (CDN or Nightly feed) and falling
 * back to `package.json`'s GitHub provider.
 * @param {unknown} [resourcesPath]
 * @param {any} [filesystem]
 * @param {any} [pathModule]
 * @returns {Record<string, any> | null}
 */
function officialPublish(resourcesPath, filesystem, pathModule) {
  if (filesystem && pathModule) {
    const packaged = readNightlyFeedConfig(resourcesPath, filesystem, pathModule);
    if (packaged && isNightlyFeedConfig(packaged)) {
      return { provider: "generic", url: packaged.url };
    }
  }
  try {
    const publish = require("../package.json").build?.publish?.[0];
    return isPlainRecord(publish) ? publish : null;
  } catch {
    return null;
  }
}

/**
 * @param {unknown} value
 */
function isPlainRecord(value) {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

// The Desktop feed is the `{filename}` route's base; electron-updater appends
// each channel and installer name to it.
const DESKTOP_FEED_PATH = spaceEndpoints.computerUpdateDesktopByFilename("");

/**
 * The Space proxy feed URL for a Space origin, or null when the origin is not
 * one this shell may send a download ticket to (https, or http on loopback,
 * never with credentials, a path, a query, or a fragment).
 * @param {unknown} value
 * @returns {string | null}
 */
function spaceFeedUrl(value) {
  if (typeof value !== "string" || value === "") return null;
  if (value.includes("?") || value.includes("#")) return null;
  let url;
  try {
    url = new URL(value);
  } catch {
    return null;
  }
  if (url.protocol !== "https:" && url.protocol !== "http:") return null;
  const host = url.hostname.replace(/^\[|\]$/g, "");
  const loopback =
    host === "127.0.0.1" || host === "::1" || host === "localhost" || host.endsWith(".localhost");
  if (url.protocol === "http:" && !loopback) return null;
  if (url.username !== "" || url.password !== "") return null;
  if (url.pathname !== "/") return null;
  return `${url.origin}${DESKTOP_FEED_PATH}`;
}

/**
 * Puts the official publish configuration back after a Space feed check.
 * @param {any} updater
 * @param {Record<string, any> | null} officialFeed
 */
function restoreOfficialFeed(updater, officialFeed) {
  if (officialFeed && typeof updater?.setFeedURL === "function") updater.setFeedURL(officialFeed);
  if (updater) updater.requestHeaders = null;
}

/**
 * @param {UpdaterOptions} options
 */
function createUpdater(options) {
  const fs = options.fs;
  const path = options.path;
  const autoUpdater = options.autoUpdater;
  const electronAutoUpdater = options.electronAutoUpdater ?? null;
  const app = options.app;
  const env = options.env ?? {};
  const userDataDir = /** @type {() => string} */ (options.userDataDir);
  const spaceHome = /** @type {() => string} */ (options.spaceHome);
  const quiesce = options.quiesce ?? options.cleanup;
  const getQuitState = /** @type {() => any} */ (options.getQuitState);
  const setQuitState = /** @type {(next: any) => void} */ (options.setQuitState);
  const onInstallAborted = options.onInstallAborted ?? (() => {});
  const waitForInstallExit = options.waitForInstallExit ?? (() => new Promise(() => {}));
  const localState = options.localState ?? (() => ({}));
  const isMainWindowVisible =
    typeof options.isMainWindowVisible === "function" ? options.isMainWindowVisible : () => true;
  const execPath =
    typeof options.execPath === "string" && options.execPath !== ""
      ? options.execPath
      : process.execPath;
  const shouldBackupDatabase = options.shouldBackupDatabase ?? (() => true);
  const log = options.log ?? (() => {});
  const hashFile = /** @type {(file: string) => Promise<string>} */ (
    options.hashFile ?? ((file) => sha256File(file, fs))
  );
  const openExternal = /** @type {(url: string) => Promise<any>} */ (options.openExternal);
  const timers = options.timers;
  const now = typeof options.now === "function" ? options.now : () => Date.now();
  const startedAt = now();
  const powerMonitor = options.powerMonitor ?? null;
  const notifyAutoInstall =
    typeof options.notifyAutoInstall === "function" ? options.notifyAutoInstall : () => {};
  // Windows scanners can lock a freshly written directory for a moment. Retry
  // a directory rename a few times before failing the backup.
  const configuredAttempts = options.backupRenameAttempts;
  const renameAttempts =
    typeof configuredAttempts === "number" && Number.isSafeInteger(configuredAttempts)
      ? configuredAttempts
      : 5;
  const sleep =
    options.sleep ??
    ((milliseconds) => new Promise((resolve) => setTimeout(resolve, milliseconds)));
  const spaceFeedFetch = options.fetch ?? null;
  const hostPlatform = options.platform ?? process.platform;
  const hostArch = options.arch ?? process.arch;
  const support =
    options.support ??
    buildSupport(app, env, options.identity ?? null, {
      fs,
      path,
      resourcesPath: options.resourcesPath ?? process.resourcesPath,
    });
  if (support.reason === "unsupported") {
    log("the desktop update channel is not supported:", support.channel);
  }
  const currentVersion = String(options.currentVersion ?? app.getVersion?.() ?? "0.0.0");
  const nightlyTrack =
    support.track === "nightly" ||
    (support.reason !== "development" && parseNightlyVersion(currentVersion) !== null);
  const defaultReleaseUrl = () =>
    nightlyTrack ? (support.supported ? NIGHTLY_COMMITS_URL : NIGHTLY_CHANNEL_URL) : RELEASES_URL;
  /** @param {unknown} version */
  const releaseUrlForTrack = (version) =>
    nightlyTrack ? NIGHTLY_COMMITS_URL : releaseUrlFor(version);
  /**
   * @param {unknown} remoteVersion
   * @param {unknown} baseVersion
   */
  const versionIsNewerForTrack = (remoteVersion, baseVersion) => {
    if (nightlyTrack) {
      const remote = parseNightlyVersion(remoteVersion);
      const current = parseNightlyVersion(baseVersion);
      return remote !== null && current !== null && remote.run > current.run;
    }
    return isNewerVersion(remoteVersion, baseVersion);
  };
  /**
   * @param {unknown} left
   * @param {unknown} right
   */
  const versionsMatchForTrack = (left, right) => {
    if (nightlyTrack) {
      const a = parseNightlyVersion(left);
      const b = parseNightlyVersion(right);
      return a !== null && b !== null && a.run === b.run && a.sha === b.sha;
    }
    return compareVersions(left, right) === 0;
  };
  /** @param {string | null} availableVersion */
  const nightlyRunFor = (availableVersion) => {
    if (!nightlyTrack) return null;
    const parsed = parseNightlyVersion(availableVersion) ?? parseNightlyVersion(currentVersion);
    return parsed === null ? null : parsed.run;
  };
  const updateFile = path.join(userDataDir(), UPDATE_FILE);

  /** @type {Set<(state: UpdaterState) => void>} */
  const listeners = new Set();
  /** @type {Array<[string, (...args: any[]) => void]>} */
  const updaterListeners = [];
  /** @type {Array<[string, (...args: any[]) => void]>} */
  const electronUpdaterListeners = [];
  /** @type {ReturnType<typeof setTimeout> | null} */
  let firstTimer = null;
  /** @type {ReturnType<typeof setInterval> | null} */
  let intervalTimer = null;
  let scheduled = false;
  /** @type {CheckTask | null} */
  let activeTask = null;
  /** @type {InstallTask | null} */
  let activeInstall = null;
  // electron-updater emits "error" before the operation's promise rejects.
  // Attribute a deferred error to a check when that check claims it first;
  // otherwise an install that has started owns it.
  const pendingUpdaterErrors = new Set();
  const claimedCheckErrors = new WeakSet();
  let libraryQuitPending = false;
  let failedLibraryQuit = false;
  /** The Space proxy feed one Space-triggered check reads, with its ticket
   * and the signed manifest's digest for the exact installer it authorizes. */
  /** @type {{ url: string, ticket: string, sha256: string } | null} */
  let spaceFeed = null;
  /** Progress hooks for the Space-triggered check currently running, if any.
   * @type {UpdaterHooks | null} */
  let activeSpaceHooks = null;
  /** Whether a Space-triggered update owns the update transaction across its
   * check, idle wait, acknowledgement, and install. */
  let spaceUpdateInFlight = false;
  /** @type {ReturnType<typeof setInterval> | null} */
  let autoInstallTimer = null;
  /** @type {ReturnType<typeof setTimeout> | null} */
  let resumeTimer = null;
  let resumeListenerAttached = false;
  /** @type {number | null} */
  let lastCheckAt = null;
  /** @type {string | null} */
  let notifiedBlockedKey = null;
  /** The last rounded download percentage forwarded to the Space.
   * @type {number | null} */
  let lastSpaceDownloadPct = null;
  /** Space proxy feed retained while a Beta update waits in AVAILABLE for the
   * User to click Download, so Download still fetches from the Space and runs
   * verifySpaceDownload() before READY. */
  /** @type {{ url: string, ticket: string, sha256: string, version: string, files: string[] } | null} */
  let pendingSpaceFeed = null;
  /** The digest-bound artifact staged for installation, rechecked before quit.
   * @type {{ file: string, sha256: string } | null} */
  let readyArtifact = null;
  // The packaged app's own publish configuration, read back after a check
  // that temporarily pointed electron-updater at a Space's proxy feed.
  /** @type {Record<string, any> | null} */
  const officialFeed = officialPublish(options.resourcesPath ?? process.resourcesPath, fs, path);
  const genericReleaseFeed = !nightlyTrack && officialFeed?.provider === "generic";
  /**
   * Configures channel and downgrade guards on `autoUpdater`.
   *
   * `electron-updater`'s `channel` setter implicitly sets `allowDowngrade = true`,
   * so `channel` must always be assigned BEFORE `allowDowngrade = false`.
   * Space proxy feeds only serve `latest.yml` / `latest-mac.yml`, so Space checks
   * force `channel = "latest"` even when the user opted into Beta.
   *
   * @param {boolean} receiveBeta
   * @param {{ forSpaceFeed?: boolean }} [opts]
   */
  const applyChannelConfig = (receiveBeta, { forSpaceFeed = false } = {}) => {
    if (!autoUpdater) return;
    if (genericReleaseFeed) {
      autoUpdater.channel = forSpaceFeed ? "latest" : receiveBeta ? "beta" : "latest";
    }
    autoUpdater.allowPrerelease = nightlyTrack ? false : receiveBeta;
    autoUpdater.allowDowngrade = false;
  };

  const initialAutoInstall = readAutoInstall();
  const savedFailedVersion = readAutoInstallFailedVersion();
  // Keep the persisted breaker only while the failed version is still newer
  // than the running build. A version that cannot be parsed or compared on
  // this track is stale data and must not block automatic updates forever.
  const initialFailedVersion =
    savedFailedVersion !== null && versionIsNewerForTrack(savedFailedVersion, currentVersion)
      ? savedFailedVersion
      : null;
  /** @type {{ status: string, currentVersion: string, availableVersion: string | null, progress: number, dismissedVersion: string | null, receiveBeta: boolean, autoInstall: boolean, autoInstallFailedVersion: string | null, autoInstallBlockedReason: "permission" | "failed" | null, manual: boolean, error: unknown, releaseUrl: string, supported: boolean, reason: string | null, track: "nightly" | "release", nightlyRun: number | null }} */
  const state = {
    status: STATUS.IDLE,
    currentVersion,
    availableVersion: null,
    progress: 0,
    dismissedVersion: readDismissedVersion(),
    receiveBeta: readReceiveBeta(),
    autoInstall: initialAutoInstall,
    autoInstallFailedVersion: initialFailedVersion,
    autoInstallBlockedReason: initialAutoInstall && initialFailedVersion !== null ? "failed" : null,
    manual: false,
    error: null,
    releaseUrl: defaultReleaseUrl(),
    supported: support.supported,
    reason: support.reason,
    track: nightlyTrack ? "nightly" : "release",
    nightlyRun: nightlyRunFor(null),
  };
  if (savedFailedVersion !== null && initialFailedVersion === null) {
    persistUpdatePreference();
  }

  function snapshot() {
    return { ...state };
  }

  function emit() {
    const next = snapshot();
    for (const listener of [...listeners]) {
      try {
        listener(next);
      } catch (error) {
        log("an update listener failed:", errorMessage(error));
      }
    }
  }

  /**
   * @param {Record<string, any>} patch
   */
  function update(patch) {
    Object.assign(state, patch);
    state.nightlyRun = nightlyRunFor(state.availableVersion);
    emit();
  }

  /**
   * Reports one update stage to the caller's hook. A failing hook never
   * interrupts the update transaction.
   * @param {UpdaterHooks | null | undefined} hooks
   * @param {UpdateProgress} update
   */
  function emitProgress(hooks, update) {
    if (typeof hooks?.progress !== "function") return;
    try {
      hooks.progress(update);
    } catch (error) {
      log("an update progress listener failed:", errorMessage(error));
    }
  }

  function readDismissedVersion() {
    try {
      if (!fs.existsSync(updateFile)) return null;
      const body = JSON.parse(fs.readFileSync(updateFile, "utf8"));
      const raw = body?.dismissedVersion;
      if (parseNightlyVersion(raw) !== null) return raw;
      const parsed = parseVersion(raw);
      return parsed === null ? null : formatVersion(parsed);
    } catch {
      return null;
    }
  }

  /** A Beta installer starts on the Beta track; a Stable installer does not. */
  function defaultReceiveBeta() {
    return isPrereleaseVersion(currentVersion);
  }

  function readReceiveBeta() {
    try {
      if (!fs.existsSync(updateFile)) return defaultReceiveBeta();
      const body = JSON.parse(fs.readFileSync(updateFile, "utf8"));
      return typeof body?.receiveBeta === "boolean" ? body.receiveBeta : defaultReceiveBeta();
    } catch {
      return defaultReceiveBeta();
    }
  }

  function readAutoInstall() {
    try {
      if (!fs.existsSync(updateFile)) return false;
      const body = JSON.parse(fs.readFileSync(updateFile, "utf8"));
      return body?.autoInstall === true;
    } catch {
      return false;
    }
  }

  function readAutoInstallFailedVersion() {
    try {
      if (!fs.existsSync(updateFile)) return null;
      const body = JSON.parse(fs.readFileSync(updateFile, "utf8"));
      return typeof body?.autoInstallFailedVersion === "string" &&
        body.autoInstallFailedVersion !== ""
        ? body.autoInstallFailedVersion
        : null;
    } catch {
      return null;
    }
  }

  function persistUpdatePreference() {
    try {
      fs.mkdirSync(userDataDir(), { recursive: true });
      fs.writeFileSync(
        updateFile,
        JSON.stringify(
          {
            version: 1,
            dismissedVersion: state.dismissedVersion,
            receiveBeta: state.receiveBeta,
            autoInstall: state.autoInstall === true,
            autoInstallFailedVersion: state.autoInstallFailedVersion ?? null,
          },
          null,
          2,
        ),
        { mode: 0o600 },
      );
      try {
        fs.chmodSync(updateFile, 0o600);
      } catch {}
    } catch (error) {
      // The choice still works for this session when the small state file
      // cannot be written. The update itself remains usable.
      log("could not save the update preference:", errorMessage(error));
    }
  }

  /**
   * Sends one low-distraction OS notification per version when an automatic
   * install is blocked by permissions or fails.
   * @param {"permission" | "failed"} kind
   * @param {string | null} version
   */
  function notifyAutoInstallBlocked(kind, version) {
    if (typeof version === "string" && version !== "") {
      const key = `${kind}:${version}`;
      if (notifiedBlockedKey === key) return;
      notifiedBlockedKey = key;
    }
    try {
      notifyAutoInstall(kind, version);
    } catch (error) {
      log("the automatic update notification failed:", errorMessage(error));
    }
  }

  /** @param {string | null} version */
  function recordAutoInstallFailure(version) {
    const failed =
      typeof version === "string" && version !== "" ? version : (state.availableVersion ?? null);
    if (failed === null) return;
    if (state.autoInstallFailedVersion === failed && state.autoInstallBlockedReason === "failed") {
      return;
    }
    state.autoInstallFailedVersion = failed;
    persistUpdatePreference();
    update({ autoInstallBlockedReason: "failed" });
    notifyAutoInstallBlocked("failed", failed);
  }

  function startAutoInstallPolling() {
    if (!state.supported || !state.autoInstall || autoInstallTimer !== null) return;
    autoInstallTimer = timers.setInterval(() => {
      void evaluateAutoInstall().catch((error) => {
        log("the automatic update check failed:", errorMessage(error));
      });
    }, AUTO_INSTALL_POLL_MS);
    autoInstallTimer?.unref?.();
  }

  function stopAutoInstallPolling() {
    if (autoInstallTimer !== null) timers.clearInterval(autoInstallTimer);
    autoInstallTimer = null;
  }

  function onPowerResume() {
    if (resumeTimer !== null) return;
    resumeTimer = timers.setTimeout(() => {
      resumeTimer = null;
      if (!state.supported) return;
      const period = nightlyTrack ? NIGHTLY_CHECK_INTERVAL_MS : CHECK_INTERVAL_MS;
      if (lastCheckAt === null || now() - lastCheckAt >= period) {
        void check({ manual: false });
      }
    }, RESUME_CHECK_DELAY_MS);
    resumeTimer?.unref?.();
  }

  function attachResumeListener() {
    if (resumeListenerAttached || typeof powerMonitor?.on !== "function") return;
    powerMonitor.on("resume", onPowerResume);
    resumeListenerAttached = true;
  }

  function detachResumeListener() {
    if (!resumeListenerAttached) return;
    try {
      powerMonitor?.removeListener?.("resume", onPowerResume);
    } catch {}
    resumeListenerAttached = false;
  }

  /**
   * @param {(state: UpdaterState) => void} callback
   */
  function subscribe(callback) {
    listeners.add(callback);
    return () => listeners.delete(callback);
  }

  /**
   * @param {string} event
   * @param {(...args: any[]) => void} callback
   */
  function onUpdater(event, callback) {
    if (!autoUpdater?.on) return;
    autoUpdater.on(event, callback);
    updaterListeners.push([event, callback]);
  }

  /**
   * @param {string} event
   * @param {(...args: any[]) => void} callback
   */
  function onElectronUpdater(event, callback) {
    if (!electronAutoUpdater?.on) return;
    electronAutoUpdater.on(event, callback);
    electronUpdaterListeners.push([event, callback]);
  }

  function start() {
    if (!state.supported || scheduled) return;
    scheduled = true;
    attachResumeListener();
    if (state.autoInstall) startAutoInstallPolling();
    firstTimer = timers.setTimeout(() => {
      firstTimer = null;
      void check({ manual: false });
      scheduleInterval();
    }, FIRST_CHECK_MS);
  }

  function scheduleInterval() {
    if (!state.supported || intervalTimer !== null) return;
    scheduled = true;
    attachResumeListener();
    if (state.autoInstall) startAutoInstallPolling();
    intervalTimer = timers.setInterval(
      () => {
        void check({ manual: false });
      },
      nightlyTrack ? NIGHTLY_CHECK_INTERVAL_MS : CHECK_INTERVAL_MS,
    );
  }

  function stop() {
    scheduled = false;
    if (firstTimer !== null) timers.clearTimeout(firstTimer);
    if (intervalTimer !== null) timers.clearInterval(intervalTimer);
    firstTimer = null;
    intervalTimer = null;
    stopAutoInstallPolling();
    if (resumeTimer !== null) timers.clearTimeout(resumeTimer);
    resumeTimer = null;
    detachResumeListener();
  }

  /** Whether a started install now owns the update state. */
  function installTookOver() {
    return state.status === STATUS.INSTALLING || activeInstall !== null;
  }

  /** An install owns the state from here on; an in-flight check must stand down. */
  function supersedeActiveCheck() {
    if (activeTask !== null) activeTask.superseded = true;
  }

  /** Marks the error a check's rejected promise carries as belonging to it.
   * @param {unknown} error
   */
  function claimCheckError(error) {
    if (error !== null && typeof error === "object") claimedCheckErrors.add(error);
    for (const entry of pendingUpdaterErrors) {
      if (entry.error === error) entry.checkOwned = true;
    }
  }

  /**
   * Decides the source after the rejecting promise's microtask had its chance
   * to claim the error.
   *
   * The error event comes before the promise rejects, so two microtask hops
   * put the decision after that continuation. The decision still runs before
   * the library's setImmediate quit, which must see the failed-install latch.
   *
   * @param {unknown} error
   */
  function attributeUpdaterError(error) {
    const entry = {
      error,
      checkOwned: error !== null && typeof error === "object" && claimedCheckErrors.has(error),
      install: activeInstall,
    };
    pendingUpdaterErrors.add(entry);
    queueMicrotask(() => {
      queueMicrotask(() => {
        pendingUpdaterErrors.delete(entry);
        if (entry.checkOwned) return;
        const install = entry.install;
        if (install?.installStarted && activeInstall === install) {
          install.fail(entry.error);
          return;
        }
        log("the desktop updater reported an error:", errorMessage(entry.error));
      });
    });
  }

  /**
   * @param {CheckTask} task
   */
  function finishWithoutUpdate(task) {
    if (task.previousStatus === STATUS.READY) {
      update({
        status: STATUS.READY,
        availableVersion: task.previousAvailableVersion,
        progress: task.previousProgress,
        releaseUrl: task.previousReleaseUrl,
        error: null,
        reason: null,
      });
      return;
    }
    readyArtifact = null;
    update({
      status: task.manual ? STATUS.UP_TO_DATE : STATUS.IDLE,
      availableVersion: null,
      progress: 0,
      error: null,
      reason: null,
      releaseUrl: defaultReleaseUrl(),
    });
  }

  /** @param {string} version @param {{ file: string, sha256: string } | null} [artifact] */
  function markReady(version, artifact = null) {
    readyArtifact = artifact;
    let changed = false;
    if (state.dismissedVersion !== version) {
      state.dismissedVersion = null;
      changed = true;
    }
    if (state.autoInstallFailedVersion !== null && version !== state.autoInstallFailedVersion) {
      state.autoInstallFailedVersion = null;
      state.autoInstallBlockedReason = null;
      changed = true;
    } else if (state.autoInstallBlockedReason === "permission") {
      state.autoInstallBlockedReason = null;
      changed = true;
    }
    if (
      state.autoInstall &&
      state.autoInstallFailedVersion !== null &&
      version === state.autoInstallFailedVersion
    ) {
      state.autoInstallBlockedReason = "failed";
    }
    if (changed) persistUpdatePreference();
    update({
      status: STATUS.READY,
      availableVersion: version,
      progress: 100,
      error: null,
      reason: null,
      releaseUrl: releaseUrlForTrack(version),
    });
    if (state.autoInstall && state.supported) startAutoInstallPolling();
  }

  /** @param {string} message */
  function verificationFailure(message) {
    return Object.assign(new Error(message), { code: "UPDATE_DIGEST_MISMATCH" });
  }

  /** Verifies the exact package a Space feed downloaded against the digest
   * carried by its authenticated ApplyUpdate request. Official feed downloads
   * return no artifact and keep electron-updater's ordinary verification.
   * @param {CheckTask} task
   * @param {unknown} files
   * @returns {Promise<{ file: string, sha256: string } | null>}
   */
  async function verifySpaceDownload(task, files) {
    const feed = spaceFeed;
    if (!feed) return null;
    const file =
      task.downloadedFile ??
      (Array.isArray(files) && typeof files[0] === "string" ? files[0] : null);
    if (!file) {
      throw verificationFailure("The verified Desktop update did not name its downloaded package.");
    }
    let digest;
    try {
      digest = await hashFile(file);
    } catch {
      throw verificationFailure("The verified Desktop update package could not be read.");
    }
    if (digest.toLowerCase() !== feed.sha256) {
      throw verificationFailure(
        "The downloaded Desktop update does not match its signed manifest digest.",
      );
    }
    return { file, sha256: feed.sha256 };
  }

  /** Rechecks a staged Space package immediately before the installer starts.
   * @returns {Promise<void>}
   */
  async function verifyReadyArtifact() {
    if (!readyArtifact) return;
    let digest;
    try {
      digest = await hashFile(readyArtifact.file);
    } catch {
      throw verificationFailure("The staged Desktop update package could not be read.");
    }
    if (digest.toLowerCase() !== readyArtifact.sha256) {
      throw verificationFailure(
        "The staged Desktop update no longer matches its signed manifest digest.",
      );
    }
  }

  /** Extracts the bare installer filename(s) electron-updater will actually
   * fetch for the current platform and architecture.
   *
   * Merged macOS manifests (`latest-mac.yml`) list both arm64/x64 `.zip` and
   * `.dmg` files, whereas `MacUpdater` downloads only the host-arch `.zip` and
   * Space manifests only declare `.zip` + `.blockmap`. Filtering here prevents
   * 404s on `.dmg` and avoids warming the wrong architecture archive.
   * @param {any} info
   * @returns {string[]}
   */
  function feedFileNames(info) {
    const raw = [];
    if (Array.isArray(info?.files)) {
      for (const entry of info.files) {
        if (typeof entry?.url === "string" && entry.url !== "") raw.push(entry.url);
      }
    }
    if (typeof info?.path === "string" && info.path !== "") raw.push(info.path);
    /** @type {string[]} */
    const all = [];
    for (const item of raw) {
      const bare = item.split(/[?#]/, 1)[0].split("/").pop() ?? "";
      if (bare && !all.includes(bare)) all.push(bare);
    }
    if (hostPlatform === "darwin") {
      const zips = all.filter((name) => name.toLowerCase().endsWith(".zip"));
      const archTag = hostArch === "arm64" ? "arm64" : hostArch === "x64" ? "x64" : null;
      if (archTag !== null) {
        const matched = zips.filter((name) => name.toLowerCase().includes(archTag));
        if (matched.length > 0) return matched;
      }
      if (zips.length > 0) return zips;
      return all.filter((name) => {
        const lower = name.toLowerCase();
        return !lower.endsWith(".dmg") && !lower.endsWith(".pkg");
      });
    }
    if (hostPlatform === "win32") {
      const exes = all.filter((name) => name.toLowerCase().endsWith(".exe"));
      if (exes.length > 0) return exes;
    }
    return all.filter((name) => {
      const lower = name.toLowerCase();
      return !lower.endsWith(".dmg") && !lower.endsWith(".pkg");
    });
  }

  /** Polls HEAD on Space-proxied Desktop artifacts when cold (`202 Accepted`)
   * so electron-updater always receives a warm `200 OK` body rather than an
   * empty `202` response.
   * @param {{ url: string, ticket: string, sha256: string } | null} feed
   * @param {string[]} filenames
   * @param {CheckTask} task
   */
  async function waitForSpaceFeedFiles(feed, filenames, task) {
    if (!feed || !spaceFeedFetch || filenames.length === 0) return;
    const base = feed.url.endsWith("/") ? feed.url : `${feed.url}/`;
    const deadline = Date.now() + 15 * 60 * 1000;
    for (const filename of filenames) {
      const targetUrl = `${base}${encodeURIComponent(filename)}`;
      while (true) {
        if (task.superseded || installTookOver()) return;
        const response = await spaceFeedFetch(targetUrl, {
          method: "HEAD",
          headers: { authorization: `Bearer ${feed.ticket}` },
        });
        if (response.status === 200) break;
        if (response.status !== 202) {
          const error = /** @type {Error & { statusCode?: number }} */ (
            new Error(`The Space update feed returned HTTP ${response.status} for ${filename}.`)
          );
          error.statusCode = response.status;
          throw error;
        }
        if (Date.now() >= deadline) {
          throw new Error("Timed out waiting for the Space to cache the Desktop update.");
        }
        const retryHeader = response.headers?.get?.("retry-after");
        const parsedSeconds = Number(retryHeader);
        const delayMs =
          Number.isFinite(parsedSeconds) && parsedSeconds > 0
            ? Math.min(parsedSeconds * 1000, 10_000)
            : 3_000;
        await sleep(delayMs);
      }
    }
  }

  /**
   * @param {CheckTask} task
   */
  async function runCheck(task) {
    pendingSpaceFeed = null;
    lastCheckAt = now();
    if (!task.keepReady) {
      update({
        status: STATUS.CHECKING,
        manual: task.manual,
        availableVersion: null,
        progress: 0,
        error: null,
        reason: null,
        releaseUrl: defaultReleaseUrl(),
      });
    }
    const abandon = () => {
      log("the desktop update check stopped because an install now owns the update");
      return {
        ok: false,
        status: state.status,
        message: "An update is already being installed.",
      };
    };
    try {
      if (!autoUpdater?.checkForUpdates || !autoUpdater?.downloadUpdate) {
        throw new Error("The update service is unavailable.");
      }
      // A Space-triggered update reads the Space's own proxy feed for this one
      // check; the official feed is put back when the check ends.
      // electron-updater sends requestHeaders from `autoUpdater.requestHeaders`
      // rather than `setFeedURL({ requestHeaders })`, so set both.
      if (spaceFeed && typeof autoUpdater.setFeedURL === "function") {
        const authHeaders = { authorization: `Bearer ${spaceFeed.ticket}` };
        autoUpdater.requestHeaders = authHeaders;
        autoUpdater.setFeedURL({
          provider: "generic",
          url: spaceFeed.url,
          requestHeaders: authHeaders,
        });
      }
      // electron-updater starts downloading from its update-available listener.
      // Disable that automatic step only while reading the manifest, validate
      // strict SemVer and forward-only ordering, then restore autoDownload and
      // start the normal background download ourselves.
      autoUpdater.autoDownload = false;
      applyChannelConfig(state.receiveBeta, { forSpaceFeed: spaceFeed !== null });
      const result = await autoUpdater.checkForUpdates();
      // A check that finishes after the User starts an install must not take
      // the Installing state, the quit flags, or the installer transaction away.
      if (task.superseded || installTookOver()) return abandon();
      if (result?.isUpdateAvailable === false) {
        finishWithoutUpdate(task);
        return { ok: true, status: state.status };
      }
      const info = result ? result.updateInfo : task.candidate;
      const version = nightlyTrack
        ? String(info?.version ?? "")
        : String(info?.version ?? "").replace(/^v/, "");
      if (nightlyTrack) {
        // Nightly stays on its own track: only a strictly newer Nightly run
        // (and never a CalVer release or a same-run rebuild) is accepted.
        const remote = parseNightlyVersion(version);
        const current = parseNightlyVersion(currentVersion);
        const staged = task.previousStatus === STATUS.READY ? task.previousAvailableVersion : null;
        const stagedNightly = parseNightlyVersion(staged);
        if (
          remote === null ||
          current === null ||
          remote.run <= current.run ||
          (stagedNightly !== null && remote.run <= stagedNightly.run)
        ) {
          finishWithoutUpdate(task);
          return { ok: true, status: state.status };
        }
      } else {
        // A staged update is newer than the installed app. A remote version at
        // or below it changes nothing: replacing it would re-download the same
        // build or downgrade the ready offer.
        const staged = task.previousStatus === STATUS.READY ? task.previousAvailableVersion : null;
        const stagedVersion = parseVersion(staged) === null ? null : staged;
        if (
          parseVersion(version) === null ||
          !isNewerVersion(version, currentVersion) ||
          (!state.receiveBeta && isPrereleaseVersion(version)) ||
          (stagedVersion !== null && !isNewerVersion(version, stagedVersion))
        ) {
          finishWithoutUpdate(task);
          return { ok: true, status: state.status };
        }

        // A Beta is offered, never downloaded behind the User's back: the footer
        // changes to Update to vX and the User chooses when to fetch it.
        if (isPrereleaseVersion(version)) {
          pendingSpaceFeed = spaceFeed
            ? { ...spaceFeed, version, files: feedFileNames(info) }
            : null;
          update({
            status: STATUS.AVAILABLE,
            availableVersion: version,
            progress: 0,
            error: null,
            reason: null,
            releaseUrl: releaseUrlFor(version),
          });
          return { ok: true, status: state.status, version };
        }
      }

      update({
        status: STATUS.DOWNLOADING,
        availableVersion: version,
        progress: 0,
        releaseUrl: releaseUrlForTrack(version),
      });
      readyArtifact = null;
      lastSpaceDownloadPct = 0;
      emitProgress(activeSpaceHooks, {
        stage: "downloading",
        progress_pct: 0,
        message: null,
      });
      await waitForSpaceFeedFiles(spaceFeed, feedFileNames(info), task);
      if (task.superseded || installTookOver()) return abandon();
      autoUpdater.autoDownload = true;
      const files = await autoUpdater.downloadUpdate();
      if (task.superseded || installTookOver()) return abandon();
      emitProgress(activeSpaceHooks, {
        stage: "verifying",
        progress_pct: null,
        message: null,
      });
      const artifact = await verifySpaceDownload(task, files);
      if (task.superseded || installTookOver()) return abandon();
      if (state.status === STATUS.DOWNLOADING) markReady(version, artifact);
      return { ok: true, status: state.status, version: state.availableVersion };
    } catch (error) {
      const message = errorMessage(error);
      claimCheckError(error);
      if (task.superseded || installTookOver()) {
        log("the desktop update check ended during an install:", message);
        return { ok: false, status: state.status, message };
      }
      // A 404 from GitHub's /releases/latest is the expected state before the
      // first Stable release; a manual check says "up to date" and no dialog
      // appears. A Space proxy feed 404 is a real feed failure, never "up to date".
      if (
        spaceFeed === null &&
        state.status !== STATUS.DOWNLOADING &&
        isNoPublishedRelease(error)
      ) {
        log("the release feed has no published version yet:", message);
        finishWithoutUpdate(task);
        return { ok: true, status: state.status };
      }
      const visible = task.manual;
      const failureReason =
        state.status === STATUS.DOWNLOADING &&
        /** @type {{ code?: string }} */ (error)?.code === "UPDATE_DIGEST_MISMATCH"
          ? "verification-failed"
          : state.status === STATUS.DOWNLOADING
            ? "download-failed"
            : "check-failed";
      if (task.previousStatus === STATUS.READY && failureReason === "check-failed") {
        update({
          status: STATUS.READY,
          availableVersion: task.previousAvailableVersion,
          progress: task.previousProgress,
          releaseUrl: task.previousReleaseUrl,
          error: visible ? message : null,
          reason: visible ? failureReason : null,
        });
      } else {
        update({
          status: visible ? STATUS.ERROR : STATUS.IDLE,
          availableVersion: null,
          progress: 0,
          error: visible ? message : null,
          reason: visible ? failureReason : null,
        });
      }
      log("the desktop update failed:", message);
      return { ok: false, error: message, reason: state.reason };
    } finally {
      if (autoUpdater) autoUpdater.autoDownload = nightlyTrack ? true : !state.receiveBeta;
      if (activeTask === task) activeTask = null;
    }
  }

  /**
   * @param {{ manual?: boolean, internal?: boolean }} [options]
   * @returns {Promise<Record<string, any>>}
   */
  function check({ manual = false, internal = false } = {}) {
    if (!state.supported) {
      const message = unsupportedMessage(state.reason, state.currentVersion);
      update({ manual: true, error: null });
      return Promise.resolve({ ok: false, supported: false, reason: state.reason, message });
    }
    if (spaceUpdateInFlight && !internal) {
      // A Space-triggered update owns the state across its check, idle wait,
      // and restart; an external check must not change state or reuse its feed.
      return Promise.resolve({
        ok: false,
        status: state.status,
        message: "Another update operation is in progress.",
      });
    }
    if (state.status === STATUS.DOWNLOADING) {
      // A manual Beta download owns the slot; it is not a check, and starting
      // a second check would replace its progress state. A check already
      // downloading shares its task, matching the concurrent-check rule.
      if (manual && !state.manual) update({ manual: true });
      if (activeTask !== null) return activeTask.promise;
      return Promise.resolve({
        ok: false,
        status: state.status,
        message: "An update is already downloading.",
      });
    }
    if (activeTask !== null) {
      if (activeTask.superseded) {
        // The install that superseded this check may have failed; the old task
        // will still settle and write nothing. Wait for its slot, then run the
        // check the User just asked for instead of reusing the dead task.
        if (manual && !state.manual) update({ manual: true });
        const previous = activeTask;
        return previous.promise.catch(() => {}).then(() => check({ manual, internal }));
      }
      activeTask.manual ||= manual;
      if (manual && activeTask.keepReady) {
        activeTask.keepReady = false;
        update({
          status: STATUS.CHECKING,
          manual: true,
          availableVersion: null,
          progress: 0,
          error: null,
          reason: null,
          releaseUrl: defaultReleaseUrl(),
        });
      } else if (manual && !state.manual) {
        update({ manual: true });
      }
      return activeTask.promise;
    }
    if (state.status === STATUS.INSTALLING) {
      if (activeInstall !== null) return activeInstall.promise;
      return Promise.resolve({ ok: false, message: "An update is already being installed." });
    }

    /** @type {((value: any) => void) | undefined} */
    let resolveTask;
    /** @type {((reason?: any) => void) | undefined} */
    let rejectTask;
    /** @type {CheckTask} */
    const task = {
      manual,
      // An install can start while a check is in flight. From then on the check
      // must not change state, download, or fail the install.
      superseded: false,
      // A silent check during a ready state must not take the restart offer
      // away. A manual press still reports the check it asked for.
      keepReady: state.status === STATUS.READY && !manual,
      candidate: null,
      downloadedFile: null,
      previousStatus: state.status,
      previousAvailableVersion: state.availableVersion,
      previousProgress: state.progress,
      previousReleaseUrl: state.releaseUrl,
      promise: new Promise((resolve, reject) => {
        resolveTask = resolve;
        rejectTask = reject;
      }),
    };
    activeTask = task;
    void runCheck(task).then(
      /** @type {(value: any) => void} */ (resolveTask),
      /** @type {(reason?: any) => void} */ (rejectTask),
    );
    return task.promise;
  }

  function confirmation() {
    const local = localState();
    return {
      required: Boolean(local.spaceRunning || local.computerRunning),
      remoteSession: Boolean(local.remoteSession),
    };
  }

  /**
   * @template T
   * @param {Promise<T> | T} promise
   * @param {string} message
   * @param {string} code
   * @returns {Promise<T>}
   */
  function withTimeout(promise, message, code) {
    return new Promise((resolve, reject) => {
      const timer = timers.setTimeout(() => {
        const error = /** @type {Error & { code: string }} */ (new Error(message));
        error.code = code;
        reject(error);
      }, CLEANUP_TIMEOUT_MS);
      Promise.resolve(promise).then(
        (value) => {
          timers.clearTimeout(timer);
          resolve(value);
        },
        (error) => {
          timers.clearTimeout(timer);
          reject(error);
        },
      );
    });
  }

  /**
   * @param {string} from
   * @param {string} to
   */
  async function renameSoon(from, to) {
    await renameWithRetry({ fs, from, to, attempts: renameAttempts, sleep });
  }

  /**
   * @param {string} root
   */
  function databaseSources(root) {
    /** @type {Array<{ source: string, relative: string }>} */
    const sources = [];
    const host = path.join(root, "host", "host.db");
    if (fs.existsSync(host)) sources.push({ source: host, relative: path.join("host", "host.db") });
    const spaces = path.join(root, "spaces");
    if (fs.existsSync(spaces)) {
      for (const entry of fs.readdirSync(spaces, { withFileTypes: true })) {
        if (!entry.isDirectory() || !SPACE_ID_PATTERN.test(entry.name)) continue;
        const source = path.join(spaces, entry.name, "db", "neha.sqlite3");
        if (fs.existsSync(source)) {
          sources.push({
            source,
            relative: path.join("spaces", entry.name, "neha.sqlite3"),
          });
        }
      }
    }
    return sources.sort((left, right) => left.relative.localeCompare(right.relative));
  }

  async function backupDatabase() {
    const sources = databaseSources(spaceHome());
    if (sources.length === 0) return;

    const directory = userDataDir();
    const temporary = path.join(directory, "space-db-backup.tmp");
    const backup = path.join(directory, "space-db-backup");
    const previous = path.join(directory, "space-db-backup.old");
    /** @type {string[]} */
    const files = [];
    fs.rmSync(temporary, { recursive: true, force: true });
    fs.mkdirSync(temporary, { recursive: true });
    try {
      for (const { source, relative } of sources) {
        for (const suffix of ["", "-wal", "-shm"]) {
          const from = `${source}${suffix}`;
          if (!fs.existsSync(from)) continue;
          const target = path.join(temporary, `${relative}${suffix}`);
          fs.mkdirSync(path.dirname(target), { recursive: true });
          fs.copyFileSync(from, target);
          files.push(`${relative.split(path.sep).join("/")}${suffix}`);
        }
      }
      // The manifest names what this backup holds and which data root and
      // version wrote it, so recovery can refuse a backup that belongs to
      // another profile and can tell the User which update it came from.
      fs.writeFileSync(
        path.join(temporary, BACKUP_META_FILE),
        `${JSON.stringify(
          {
            createdAt: new Date().toISOString(),
            fromVersion: currentVersion,
            toVersion: state.availableVersion ?? currentVersion,
            spaceHome: spaceHome(),
            files,
          },
          null,
          2,
        )}\n`,
      );

      // Publish a complete directory with one rename. A .old entry left by an
      // earlier failed install is the last recoverable copy: keep it until the
      // new backup is fully in place.
      if (fs.existsSync(backup)) {
        if (fs.existsSync(previous)) {
          // The earlier copy already sits in .old and stays. Only this older
          // duplicate can go before the new directory takes its place.
          fs.rmSync(backup, { recursive: true, force: true });
        } else {
          await renameSoon(backup, previous);
        }
      }
      await renameSoon(temporary, backup);
      if (fs.existsSync(previous)) {
        try {
          fs.rmSync(previous, { recursive: true, force: true });
        } catch (error) {
          log("could not remove the previous Space database backup:", errorMessage(error));
        }
      }
    } catch (error) {
      try {
        fs.rmSync(temporary, { recursive: true, force: true });
      } catch {}
      if (fs.existsSync(previous) && !fs.existsSync(backup)) {
        try {
          await renameSoon(previous, backup);
        } catch (restoreError) {
          // Keep the last recoverable copy in place for the next attempt.
          log("could not restore the previous Space database backup:", errorMessage(restoreError));
        }
      }
      throw error;
    }
  }

  function installerMissing() {
    let installerPath;
    try {
      installerPath = autoUpdater?.installerPath;
    } catch {
      return false;
    }
    if (typeof installerPath !== "string" || installerPath === "") return false;
    try {
      if (!fs.existsSync(installerPath)) return true;
      return typeof fs.statSync === "function" && !fs.statSync(installerPath).isFile();
    } catch {
      return true;
    }
  }

  /** The directory whose writability decides whether this update can install. */
  function installDirectory() {
    if (hostPlatform === "win32") return path.dirname(execPath);
    if (hostPlatform === "darwin") {
      const resolved = path.resolve(execPath);
      const root = path.parse(resolved).root;
      const segments = resolved.slice(root.length).split(path.sep).filter(Boolean);
      const bundleIndex = segments.findIndex((/** @type {string} */ segment) =>
        segment.toLowerCase().endsWith(".app"),
      );
      if (bundleIndex < 0) return path.dirname(resolved);
      return path.join(root, ...segments.slice(0, bundleIndex));
    }
    return path.dirname(execPath);
  }

  /**
   * Probes the install directory with a real create-and-delete file, because
   * `fs.accessSync(W_OK)` misses Windows NTFS ACL and UAC VirtualStore cases.
   * The updater only runs on Windows and macOS; other hosts answer writable
   * without probing an arbitrary directory.
   * @returns {{ writable: boolean, directory: string, reason?: string }}
   */
  function checkInstallDirWritable() {
    const directory = installDirectory();
    if (hostPlatform !== "win32" && hostPlatform !== "darwin") {
      return { writable: true, directory };
    }
    const probe = path.join(
      directory,
      `.neha-update-probe-${process.pid}-${randomBytes(8).toString("hex")}`,
    );
    /** @type {number | null} */
    let descriptor = null;
    let created = false;
    try {
      descriptor = fs.openSync(probe, "wx", 0o600);
      created = true;
      fs.closeSync(descriptor);
      descriptor = null;
      fs.unlinkSync(probe);
      created = false;
      return { writable: true, directory };
    } catch (error) {
      if (descriptor !== null) {
        try {
          fs.closeSync(descriptor);
        } catch {}
      }
      if (created) {
        try {
          fs.unlinkSync(probe);
        } catch {}
      }
      return { writable: false, directory, reason: errorMessage(error) };
    }
  }

  /** Whether the OS reports the machine idle for ten minutes or locked. */
  function systemIdleForAutoInstall() {
    if (!powerMonitor) return false;
    try {
      if (
        typeof powerMonitor.getSystemIdleTime === "function" &&
        powerMonitor.getSystemIdleTime() >= AUTO_INSTALL_IDLE_SECONDS
      ) {
        return true;
      }
      if (
        typeof powerMonitor.getSystemIdleState === "function" &&
        powerMonitor.getSystemIdleState(AUTO_INSTALL_IDLE_SECONDS) === "locked"
      ) {
        return true;
      }
    } catch {
      return false;
    }
    return false;
  }

  /** Whether the shell is already quitting, so no automatic install may start. */
  function isQuitting() {
    try {
      const quit = getQuitState() ?? {};
      return quit.quitting === true || quit.userQuitting === true;
    } catch {
      return true;
    }
  }

  /**
   * Installs a ready update automatically only when every idle guardrail
   * holds. The actual install always reuses the single safe transaction.
   */
  async function evaluateAutoInstall() {
    if (
      !state.supported ||
      !state.autoInstall ||
      state.status !== STATUS.READY ||
      !state.availableVersion ||
      activeInstall !== null ||
      activeTask !== null ||
      spaceUpdateInFlight ||
      isQuitting()
    ) {
      return;
    }
    const version = state.availableVersion;
    if (now() - startedAt < AUTO_INSTALL_STARTUP_GRACE_MS) return;
    if (version === state.dismissedVersion) return;
    if (version === state.autoInstallFailedVersion) return;
    const recoveringPermission = state.autoInstallBlockedReason === "permission";
    let local;
    try {
      local = localState() ?? {};
    } catch (error) {
      log("could not read the local computer state:", errorMessage(error));
      return;
    }
    const busy = Boolean(local.activeActions || local.remoteSession || local.voiceCallActive);
    const idle = systemIdleForAutoInstall();
    if ((busy || !idle) && !recoveringPermission) return;
    const writable = checkInstallDirWritable();
    if (!writable.writable) {
      if (!recoveringPermission) {
        log("the Desktop update install directory is not writable:", writable.reason ?? "");
        update({ autoInstallBlockedReason: "permission" });
      }
      notifyAutoInstallBlocked("permission", version);
      return;
    }
    if (recoveringPermission) {
      update({ autoInstallBlockedReason: null });
    }
    if (busy || !idle) return;
    if (
      state.status !== STATUS.READY ||
      state.availableVersion !== version ||
      activeInstall !== null ||
      activeTask !== null ||
      spaceUpdateInFlight ||
      !state.autoInstall ||
      isQuitting()
    ) {
      return;
    }
    let visible = true;
    try {
      visible = Boolean(isMainWindowVisible());
    } catch {
      visible = true;
    }
    const pending = {
      fromVersion: currentVersion,
      toVersion: version,
      restoreHidden: !visible,
      source: "auto",
      ts: now(),
    };
    /** @type {string | null} */
    let pendingFile = null;
    try {
      const directory = userDataDir();
      fs.mkdirSync(directory, { recursive: true });
      pendingFile = path.join(directory, PENDING_UPDATE_FILE);
      fs.writeFileSync(pendingFile, JSON.stringify(pending, null, 2), { mode: 0o600 });
      try {
        fs.chmodSync(pendingFile, 0o600);
      } catch {}
    } catch (error) {
      log("could not write the pending update marker:", errorMessage(error));
      if (pendingFile !== null) {
        try {
          fs.unlinkSync(pendingFile);
        } catch {}
      }
      return;
    }
    let installed;
    try {
      installed = await install({ confirmed: true, source: "auto" });
    } catch (error) {
      log("the automatic update could not run:", errorMessage(error));
      if (pendingFile !== null) {
        try {
          fs.unlinkSync(pendingFile);
        } catch {}
      }
      recordAutoInstallFailure(version);
      return;
    }
    if (!installed?.ok) {
      if (pendingFile !== null) {
        try {
          fs.unlinkSync(pendingFile);
        } catch {}
      }
      if (installed?.reason === "user-quitting" || isQuitting()) return;
      recordAutoInstallFailure(version);
    }
  }

  /** The staged installer file, preferring the digest-bound artifact. */
  function stagedInstallerPath() {
    if (typeof readyArtifact?.file === "string" && readyArtifact.file !== "") {
      return readyArtifact.file;
    }
    try {
      const installerPath = autoUpdater?.installerPath;
      if (typeof installerPath === "string" && installerPath !== "") return installerPath;
    } catch {}
    try {
      // macOS MacUpdater inherits AppUpdater directly and has no installerPath
      // getter; the official background download is recorded on its helper.
      const helperFile = autoUpdater?.downloadedUpdateHelper?.file;
      return typeof helperFile === "string" && helperFile !== "" ? helperFile : null;
    } catch {
      return null;
    }
  }

  /** @param {string | null} file */
  function installerFileExists(file) {
    if (typeof file !== "string" || file === "") return false;
    try {
      if (!fs.existsSync(file)) return false;
      return typeof fs.statSync !== "function" || fs.statSync(file).isFile();
    } catch {
      return false;
    }
  }

  /**
   * @param {InstallTask} task
   */
  async function runInstall(task) {
    // task.source names who asked for this install ("remote" for a Space
    // request, "auto" for the idle auto-installer; the tray and footer omit
    // it). The failure breaker only trips for automatic installs.
    supersedeActiveCheck();
    const quitState = getQuitState();
    const resumeChecks = firstTimer !== null ? "first" : intervalTimer !== null ? "interval" : null;
    try {
      if (readyArtifact) {
        // The install owns the state while its asynchronous hash runs, so a
        // concurrent check cannot replace the transaction.
        update({ status: STATUS.INSTALLING, error: null, reason: null, manual: false });
        try {
          await verifyReadyArtifact();
        } catch (error) {
          readyArtifact = null;
          const message = errorMessage(error);
          update({
            status: STATUS.ERROR,
            availableVersion: null,
            progress: 0,
            error: message,
            reason: "verification-failed",
            releaseUrl: defaultReleaseUrl(),
          });
          return { ok: false, error: message, reason: "verification-failed" };
        }
      }
      if (installerMissing()) {
        const message = "The downloaded installer is missing. Check for updates again.";
        update({
          status: STATUS.ERROR,
          availableVersion: null,
          progress: 0,
          error: message,
          reason: "installer-missing",
          releaseUrl: defaultReleaseUrl(),
        });
        log("the desktop update installer is missing:", message);
        return { ok: false, error: message, reason: "installer-missing" };
      }
      failedLibraryQuit = false;
      update({
        status: STATUS.INSTALLING,
        error: null,
        reason: null,
        manual: false,
      });
      stop();
      await withTimeout(
        Promise.resolve().then(quiesce),
        `Neha could not stop the Local Space or Local Computer within ${CLEANUP_TIMEOUT_MS / 1000} seconds. Quit Neha manually and try again.`,
        "CLEANUP_TIMEOUT",
      );
      if (getQuitState().userQuitting) {
        return { ok: false, reason: "user-quitting", message: "Neha is quitting." };
      }
      if (shouldBackupDatabase()) {
        try {
          await backupDatabase();
        } catch (error) {
          /** @type {Error & { code?: string }} */ (error).code = "BACKUP_FAILED";
          throw error;
        }
      } else {
        log(
          "the pre-update Space database backup was skipped because the Local Space is awaiting recovery",
        );
      }
      setQuitState({ quitting: true, cleanupDone: true });
      task.installStarted = true;
      const exitController = new AbortController();
      task.exitController = exitController;
      const watchdogError = /** @type {Error & { code: string }} */ (
        new Error("The update installer did not start or exit. Neha is still running; try again.")
      );
      watchdogError.code = "INSTALL_WATCHDOG";
      const watchdog = new Promise((resolve) => {
        task.watchdogTimer = timers.setTimeout(() => resolve(watchdogError), INSTALL_WATCHDOG_MS);
      });
      const exited = Promise.resolve().then(() => waitForInstallExit(exitController.signal));
      try {
        autoUpdater.quitAndInstall(true, true);
      } catch (error) {
        // BaseUpdater.install reports most failures through the error event and
        // returns false. A synchronous throw is still a supported failure path.
        task.fail(error);
      }
      const outcome = /** @type {{ error?: unknown, ok?: boolean }} */ (
        await Promise.race([
          task.failure.then((error) => ({ error })),
          exited.then(() => ({ ok: true })),
          watchdog.then((error) => ({ error })),
        ])
      );
      if (outcome.error) throw outcome.error;
      return { ok: true };
    } catch (error) {
      if (task.installStarted) {
        failedLibraryQuit = true;
        // BaseUpdater keeps this latch after a failed spawn. Leave it set and a
        // retry is ignored before it can reach the installer again.
        if (autoUpdater) autoUpdater.quitAndInstallCalled = false;
      }
      const currentQuit = getQuitState();
      if (!currentQuit.userQuitting) {
        // An aborted install restores the pre-transaction flags and asks the
        // main process to make stopped local services startable again.
        setQuitState(quitState);
        try {
          onInstallAborted(error);
        } catch (recoveryError) {
          log(
            "could not recover local services after the update abort:",
            errorMessage(recoveryError),
          );
        }
        if (resumeChecks === "first") start();
        else if (resumeChecks === "interval") scheduleInterval();
        else if (state.supported && state.autoInstall) {
          attachResumeListener();
          startAutoInstallPolling();
        }
      }
      const failure = /** @type {{ code?: string }} */ (error);
      const reason =
        failure?.code === "CLEANUP_TIMEOUT"
          ? "cleanup-timeout"
          : failure?.code === "BACKUP_FAILED"
            ? "backup-failed"
            : failure?.code === "INSTALL_WATCHDOG"
              ? "install-timeout"
              : "install-failed";
      update({ status: STATUS.READY, error: errorMessage(error), reason });
      if (task.source === "auto" && !currentQuit.userQuitting) {
        recordAutoInstallFailure(state.availableVersion);
      }
      log("the desktop update was not installed:", errorMessage(error));
      return { ok: false, error: errorMessage(error), reason };
    } finally {
      if (task.watchdogTimer !== null) timers.clearTimeout(task.watchdogTimer);
      task.exitController?.abort();
      if (activeInstall === task) activeInstall = null;
    }
  }

  /**
   * @param {{ confirmed?: boolean, source?: string | null }} [options]
   */
  function install({ confirmed = false, source = null } = {}) {
    if (activeInstall !== null) return activeInstall.promise;
    if (state.status !== STATUS.READY || !state.availableVersion) {
      return Promise.resolve({ ok: false, message: "No update is ready to install." });
    }
    if (!confirmed) {
      const ask = confirmation();
      if (ask.required) {
        return Promise.resolve({
          ok: false,
          confirmationRequired: true,
          remoteSession: ask.remoteSession,
        });
      }
    }

    /** @type {((value: any) => void) | undefined} */
    let resolveInstall;
    /** @type {((reason?: any) => void) | undefined} */
    let rejectInstall;
    /** @type {((error: unknown) => void) | undefined} */
    let failInstall;
    /** @type {InstallTask} */
    const task = {
      failure: new Promise((resolve) => {
        failInstall = resolve;
      }),
      fail: (error) => /** @type {(error: unknown) => void} */ (failInstall)(error),
      installStarted: false,
      watchdogTimer: null,
      exitController: null,
      source: typeof source === "string" && source !== "" ? source : null,
      promise: new Promise((resolve, reject) => {
        resolveInstall = resolve;
        rejectInstall = reject;
      }),
    };
    activeInstall = task;
    void runInstall(task).then(
      /** @type {(value: any) => void} */ (resolveInstall),
      /** @type {(reason?: any) => void} */ (rejectInstall),
    );
    return task.promise;
  }

  /** Downloads the Beta the User accepted; a Stable update never waits here. */
  function download() {
    if (activeInstall !== null || state.status === STATUS.INSTALLING) {
      return Promise.resolve({ ok: false, message: "An update is already being installed." });
    }
    if (activeTask !== null) {
      // A check or another download is already the owner of the slot.
      return Promise.resolve({
        ok: false,
        status: state.status,
        message: "Another update operation is in progress.",
      });
    }
    if (state.status !== STATUS.AVAILABLE || !state.availableVersion) {
      return Promise.resolve({ ok: false, message: "No update is waiting to download." });
    }
    const version = state.availableVersion;
    /** @type {((value: any) => void) | undefined} */
    let resolveTask;
    /** @type {CheckTask} */
    const task = {
      // The same slot a check uses, so a check or a second download cannot
      // run beside this download and overwrite its state.
      manual: true,
      superseded: false,
      keepReady: false,
      candidate: null,
      downloadedFile: null,
      previousStatus: state.status,
      previousAvailableVersion: state.availableVersion,
      previousProgress: state.progress,
      previousReleaseUrl: state.releaseUrl,
      promise: new Promise((resolve) => {
        resolveTask = resolve;
      }),
    };
    const activeSpaceFeed =
      pendingSpaceFeed !== null && pendingSpaceFeed.version === version ? pendingSpaceFeed : null;
    activeTask = task;
    update({ status: STATUS.DOWNLOADING, progress: 0, error: null, reason: null });
    void (async () => {
      if (activeSpaceFeed !== null) {
        spaceFeed = activeSpaceFeed;
      }
      try {
        if (!autoUpdater?.downloadUpdate) throw new Error("The update service is unavailable.");
        if (activeSpaceFeed !== null) {
          if (typeof autoUpdater.setFeedURL !== "function") {
            throw new Error("The update service is unavailable.");
          }
          const authHeaders = { authorization: `Bearer ${activeSpaceFeed.ticket}` };
          autoUpdater.requestHeaders = authHeaders;
          autoUpdater.setFeedURL({
            provider: "generic",
            url: activeSpaceFeed.url,
            requestHeaders: authHeaders,
          });
          await waitForSpaceFeedFiles(activeSpaceFeed, activeSpaceFeed.files, task);
          if (task.superseded || installTookOver()) {
            return { ok: false, status: state.status };
          }
        }
        const files = await autoUpdater.downloadUpdate();
        if (task.superseded || installTookOver()) {
          return { ok: false, status: state.status };
        }
        const artifact = await verifySpaceDownload(task, files);
        if (task.superseded || installTookOver()) {
          return { ok: false, status: state.status };
        }
        if (state.status === STATUS.DOWNLOADING) {
          pendingSpaceFeed = null;
          markReady(version, artifact);
        }
        return { ok: true, status: state.status, version: state.availableVersion };
      } catch (error) {
        const message = errorMessage(error);
        const verification =
          typeof error === "object" &&
          error !== null &&
          /** @type {any} */ (error).code === "UPDATE_DIGEST_MISMATCH";
        log("the desktop update download failed:", message);
        if (verification) {
          pendingSpaceFeed = null;
          readyArtifact = null;
          update({
            status: STATUS.ERROR,
            availableVersion: null,
            progress: 0,
            error: message,
            reason: "verification-failed",
            releaseUrl: defaultReleaseUrl(),
          });
          return { ok: false, error: message, reason: "verification-failed" };
        }
        if (activeSpaceFeed !== null && isNonRetryableSpaceFeedError(error)) {
          pendingSpaceFeed = null;
          readyArtifact = null;
          update({
            status: STATUS.ERROR,
            availableVersion: null,
            progress: 0,
            error: message,
            reason: "download-failed",
            releaseUrl: defaultReleaseUrl(),
          });
          return { ok: false, error: message, reason: "download-failed" };
        }
        update({
          status: STATUS.AVAILABLE,
          availableVersion: version,
          progress: 0,
          error: message,
          reason: "download-failed",
          releaseUrl: releaseUrlForTrack(version),
        });
        return { ok: false, error: message, reason: "download-failed" };
      } finally {
        if (activeSpaceFeed !== null) {
          spaceFeed = null;
          restoreOfficialFeed(autoUpdater, officialFeed);
          applyChannelConfig(state.receiveBeta);
        }
        if (activeTask === task) activeTask = null;
      }
    })().then(/** @type {(value: any) => void} */ (resolveTask));
    return task.promise;
  }

  /**
   * Applies an update the Space asked this Computer to install.
   *
   * A Desktop-managed Computer is updated through this shell, never by its
   * daemon. The daemon forwards the Space's request; here it becomes a
   * manual check against the Space's proxy feed only when the request carries
   * both its short-lived ticket and the signed manifest's artifact digest. The
   * downloaded package is hashed before READY and again before quitAndInstall.
   * Without that binding the shell never installs a Space-feed package: it
   * falls back to the ordinary official feed. The Computer's token never
   * reaches this shell, and the ticket travels only in the request header,
   * never in a URL or a log line. Without `auto_install` Restarting stays the
   * User's choice; with it the shell verifies, waits for this computer to be
   * idle, and reuses the same install transaction the tray uses.
   *
   * @param {unknown} request
   * @param {UpdaterHooks} [hooks]
   * @returns {Promise<Record<string, any>>}
   */
  async function applySpaceUpdate(request, hooks = {}) {
    const parsed = /** @type {any} */ (request);
    const autoInstall = isPlainRecord(parsed) && parsed.auto_install === true;
    if (nightlyTrack) {
      // A Release Space may push its own release package; installing it over a
      // Nightly desktop would downgrade the local databases. Nightly never
      // switches feeds and ignores every Space update request.
      log("the Space-triggered update was ignored on a Nightly build");
      if (autoInstall) {
        emitProgress(hooks, {
          stage: "failed",
          progress_pct: null,
          message: "Nightly builds ignore Space-triggered updates.",
        });
      }
      return { ok: true, ignored: true, reason: "nightly" };
    }
    if (!isPlainRecord(parsed)) {
      return { ok: false, message: "The Space's update request is not usable." };
    }
    /** @param {Record<string, any>} result */
    const fail = (result) => {
      emitProgress(hooks, {
        stage: "failed",
        progress_pct: null,
        message:
          typeof result.message === "string" && result.message !== ""
            ? result.message
            : typeof result.error === "string" && result.error !== ""
              ? result.error
              : "The update could not be completed.",
      });
      return result;
    };
    const ticket =
      typeof parsed.desktop_feed_ticket === "string" && parsed.desktop_feed_ticket !== ""
        ? parsed.desktop_feed_ticket
        : null;
    const expected = parsed.expected_sha256;
    const expectedDigest =
      typeof expected === "string" && /^[0-9a-f]{64}$/i.test(expected)
        ? expected.toLowerCase()
        : null;
    const bound = ticket !== null && expectedDigest !== null;
    const url = bound ? spaceFeedUrl(parsed.space_url) : null;
    if (bound && !url) {
      return fail({
        ok: false,
        message: "The Space did not name a usable update origin.",
      });
    }
    if (!state.supported) {
      const message = unsupportedMessage(state.reason, state.currentVersion);
      return fail({ ok: false, supported: false, reason: state.reason, message });
    }
    if (
      spaceUpdateInFlight ||
      state.status === STATUS.DOWNLOADING ||
      state.status === STATUS.INSTALLING ||
      activeTask !== null ||
      activeInstall !== null
    ) {
      return fail({
        ok: false,
        status: state.status,
        message: "Another update operation is in progress.",
      });
    }
    if (bound && typeof autoUpdater?.setFeedURL !== "function") {
      return fail({ ok: false, message: "The update service is unavailable." });
    }
    spaceUpdateInFlight = true;
    spaceFeed = bound && url ? { url, ticket, sha256: expectedDigest } : null;
    activeSpaceHooks = hooks;
    lastSpaceDownloadPct = null;
    try {
      const sameReady =
        autoInstall &&
        state.status === STATUS.READY &&
        versionsMatchForTrack(state.availableVersion, parsed.target_version);
      let verifiedReady = false;
      if (sameReady && expectedDigest !== null) {
        emitProgress(hooks, { stage: "verifying", progress_pct: null, message: null });
        const stagedFile = stagedInstallerPath();
        let digest = null;
        if (stagedFile !== null && installerFileExists(stagedFile)) {
          try {
            digest = (await hashFile(stagedFile)).toLowerCase();
          } catch {
            digest = null;
          }
        }
        if (digest !== null && digest === expectedDigest && stagedFile !== null) {
          readyArtifact = { file: stagedFile, sha256: expectedDigest };
          verifiedReady = true;
        } else {
          // The staged copy no longer matches the manifest. Clear it so the
          // staged-version guard does not block a fresh Space-feed download.
          readyArtifact = null;
          pendingSpaceFeed = null;
          update({
            status: STATUS.IDLE,
            availableVersion: null,
            progress: 0,
            error: null,
            reason: null,
            releaseUrl: defaultReleaseUrl(),
          });
          if (stagedFile !== null) {
            try {
              fs.unlinkSync(stagedFile);
            } catch {}
          }
        }
      }
      if (!verifiedReady) {
        let result;
        try {
          result = await check({ manual: true, internal: true });
        } catch (error) {
          const message = errorMessage(error);
          return fail({ ok: false, error: message, message });
        }
        if (!result?.ok) return fail(result);
        if (!autoInstall) return result;
        if (state.status !== STATUS.READY) {
          const message =
            typeof result.message === "string" && result.message !== ""
              ? result.message
              : result.status === STATUS.UP_TO_DATE
                ? "This Desktop is already up to date."
                : result.status === STATUS.AVAILABLE
                  ? "This update requires confirmation before downloading."
                  : "The update did not become ready to install.";
          emitProgress(hooks, { stage: "failed", progress_pct: null, message });
          return result;
        }
        const targetVersion =
          typeof parsed.target_version === "string" ? parsed.target_version : null;
        const readyVersion = state.availableVersion;
        if (
          readyVersion === null ||
          (!versionsMatchForTrack(readyVersion, targetVersion) &&
            !versionIsNewerForTrack(readyVersion, targetVersion))
        ) {
          return fail({
            ok: false,
            status: state.status,
            message: `The ready update is ${readyVersion ?? "unknown"}, not the requested ${targetVersion ?? "version"}.`,
          });
        }
        if (expectedDigest !== null && readyArtifact?.sha256 !== expectedDigest) {
          return fail({
            ok: false,
            status: state.status,
            message: "The ready Desktop update is not the verified package the Space requested.",
          });
        }
      }
      // The Space feed and its download hook belong to the check transaction
      // only; release both before any directory probe or idle wait so a long
      // wait never holds a ticket or forwards unrelated progress.
      spaceFeed = null;
      activeSpaceHooks = null;
      lastSpaceDownloadPct = null;
      restoreOfficialFeed(autoUpdater, officialFeed);
      applyChannelConfig(state.receiveBeta);

      const writable = checkInstallDirWritable();
      if (!writable.writable) {
        log("the Desktop update install directory is not writable:", writable.reason ?? "");
        return fail({
          ok: false,
          status: STATUS.READY,
          reason: "permission",
          message: PERMISSION_REQUIRED_MESSAGE,
        });
      }
      const busy = () => {
        const local = localState() ?? {};
        return Boolean(local.activeActions || local.remoteSession || local.voiceCallActive);
      };
      if (busy()) {
        emitProgress(hooks, { stage: "waiting_for_idle", progress_pct: null, message: null });
        let idle = false;
        for (let poll = 0; poll < IDLE_POLL_LIMIT; poll += 1) {
          await sleep(IDLE_POLL_MS);
          if (!busy()) {
            idle = true;
            break;
          }
        }
        if (!idle) {
          return fail({
            ok: false,
            status: STATUS.READY,
            reason: "waiting-for-idle-timeout",
            message: IDLE_TIMEOUT_MESSAGE,
          });
        }
      }
      // The idle wait may have outlived the staged package or its verification
      // state; re-check before announcing a restart the installer cannot do.
      if (state.status !== STATUS.READY || installerMissing()) {
        const missing = installerMissing();
        const message = missing
          ? "The downloaded installer is missing. Check for updates again."
          : "No update is ready to install.";
        if (missing) {
          update({
            status: STATUS.ERROR,
            availableVersion: null,
            progress: 0,
            error: message,
            reason: "installer-missing",
            releaseUrl: defaultReleaseUrl(),
          });
        }
        return fail({
          ok: false,
          status: state.status,
          error: message,
          message,
          reason: missing ? "installer-missing" : "not-ready",
        });
      }
      if (readyArtifact) {
        try {
          await verifyReadyArtifact();
        } catch (error) {
          readyArtifact = null;
          const message = errorMessage(error);
          update({
            status: STATUS.ERROR,
            availableVersion: null,
            progress: 0,
            error: message,
            reason: "verification-failed",
            releaseUrl: defaultReleaseUrl(),
          });
          return fail({
            ok: false,
            status: STATUS.ERROR,
            error: message,
            message,
            reason: "verification-failed",
          });
        }
      }
      let visible = true;
      try {
        visible = Boolean(isMainWindowVisible());
      } catch {
        visible = true;
      }
      const pending = {
        fromVersion: currentVersion,
        toVersion: state.availableVersion ?? parsed.target_version,
        restoreHidden: !visible,
        source: "remote",
        ts: now(),
      };
      /** @type {string | null} */
      let pendingFile = null;
      try {
        const directory = userDataDir();
        fs.mkdirSync(directory, { recursive: true });
        pendingFile = path.join(directory, PENDING_UPDATE_FILE);
        fs.writeFileSync(pendingFile, JSON.stringify(pending, null, 2), { mode: 0o600 });
        try {
          fs.chmodSync(pendingFile, 0o600);
        } catch {}
      } catch (error) {
        log("could not write the pending update marker:", errorMessage(error));
      }
      /** @type {Promise<unknown>} */
      let ackPromise = Promise.resolve();
      if (typeof hooks?.waitForDesktopUpdateAck === "function") {
        try {
          ackPromise = Promise.resolve(
            hooks.waitForDesktopUpdateAck(parsed.request_id, ACK_TIMEOUT_MS),
          ).catch((error) => {
            log("the update restart acknowledgement failed:", errorMessage(error));
          });
        } catch (error) {
          log("the update restart acknowledgement failed:", errorMessage(error));
        }
      }
      emitProgress(hooks, { stage: "restarting", progress_pct: null, message: null });
      await ackPromise;
      const installed = await install({ confirmed: true, source: "remote" });
      if (!installed?.ok) {
        if (pendingFile !== null) {
          try {
            fs.unlinkSync(pendingFile);
          } catch {}
        }
        return fail(installed ?? { ok: false, message: "The update could not be installed." });
      }
      return installed;
    } finally {
      spaceUpdateInFlight = false;
      activeSpaceHooks = null;
      spaceFeed = null;
      lastSpaceDownloadPct = null;
      restoreOfficialFeed(autoUpdater, officialFeed);
      applyChannelConfig(state.receiveBeta);
    }
  }

  /**
   * Persists the Beta choice. Turning it off never downgrades: on generic CDN
   * release feeds `applyChannelConfig` sets `channel` before explicitly
   * re-asserting `allowDowngrade = false`, so the next Stable release is how a
   * Beta install returns to the Stable track.
   *
   * @param {unknown} enabled
   */
  function setReceiveBeta(enabled) {
    const next = enabled === true;
    if (state.receiveBeta === next) return { ok: true, receiveBeta: next };
    if (spaceUpdateInFlight) {
      return {
        ok: false,
        message: "The Beta setting cannot change while an update is in progress.",
        receiveBeta: state.receiveBeta,
      };
    }
    if (
      state.status === STATUS.DOWNLOADING ||
      state.status === STATUS.INSTALLING ||
      activeInstall !== null
    ) {
      return {
        ok: false,
        message: "The Beta setting cannot change while an update is downloading or installing.",
        receiveBeta: state.receiveBeta,
      };
    }
    state.receiveBeta = next;
    if (autoUpdater) {
      applyChannelConfig(next);
      if (activeTask === null) autoUpdater.autoDownload = nightlyTrack ? true : !next;
    }
    if (!next && state.availableVersion && isPrereleaseVersion(state.availableVersion)) {
      pendingSpaceFeed = null;
      update({
        status: STATUS.IDLE,
        availableVersion: null,
        progress: 0,
        error: null,
        reason: null,
        releaseUrl: defaultReleaseUrl(),
      });
    }
    persistUpdatePreference();
    emit();
    return { ok: true, receiveBeta: next };
  }

  /**
   * Persists the local automatic-install choice. It cannot change while a
   * Space-triggered update or an install owns the update transaction.
   *
   * @param {unknown} enabled
   */
  function setAutoInstall(enabled) {
    const next = enabled === true;
    if (state.autoInstall === next) return { ok: true, autoInstall: next };
    if (spaceUpdateInFlight) {
      return {
        ok: false,
        reason: "update-in-progress",
        message: "The automatic update setting cannot change while an update is in progress.",
        autoInstall: state.autoInstall,
      };
    }
    if (
      state.status === STATUS.DOWNLOADING ||
      state.status === STATUS.INSTALLING ||
      activeInstall !== null
    ) {
      return {
        ok: false,
        reason: "auto-install-busy",
        message:
          "The automatic update setting cannot change while an update is downloading or installing.",
        autoInstall: state.autoInstall,
      };
    }
    state.autoInstall = next;
    if (next) {
      if (
        state.autoInstallFailedVersion !== null &&
        (state.availableVersion === null ||
          state.availableVersion === state.autoInstallFailedVersion)
      ) {
        state.autoInstallBlockedReason = "failed";
      }
      if (state.status === STATUS.READY) startAutoInstallPolling();
    } else {
      stopAutoInstallPolling();
      state.autoInstallBlockedReason = null;
    }
    persistUpdatePreference();
    emit();
    return { ok: true, autoInstall: next };
  }

  function dismiss() {
    if (
      (state.status !== STATUS.READY && state.status !== STATUS.AVAILABLE) ||
      !state.availableVersion
    ) {
      return { ok: false, message: "No update is ready to dismiss." };
    }
    state.dismissedVersion = state.availableVersion;
    persistUpdatePreference();
    emit();
    return { ok: true };
  }

  async function openReleaseNotes() {
    const target = nightlyTrack
      ? state.releaseUrl
      : state.availableVersion
        ? state.releaseUrl
        : RELEASES_URL;
    const allowed = nightlyTrack
      ? target === NIGHTLY_COMMITS_URL || target === NIGHTLY_CHANNEL_URL
      : target === RELEASES_URL || target.startsWith(`${RELEASES_URL}/`);
    if (!allowed) {
      throw new Error("The release address is not allowed.");
    }
    await openExternal(target);
    return { ok: true };
  }

  onUpdater("checking-for-update", () => {
    // electron-updater emits this during checkForUpdates(). A background check
    // over a ready update keeps its restart offer and its downloaded version.
    if (activeTask !== null && !activeTask.keepReady) {
      update({ status: STATUS.CHECKING, progress: 0, error: null });
    }
  });
  onUpdater("update-available", (info) => {
    if (activeTask !== null) activeTask.candidate = info;
  });
  onUpdater("download-progress", (progress) => {
    if (state.status !== STATUS.DOWNLOADING || !Number.isFinite(progress?.percent)) return;
    const percent = Math.max(0, Math.min(100, progress.percent));
    update({ progress: percent });
    const rounded = Math.round(percent);
    if (rounded === lastSpaceDownloadPct) return;
    lastSpaceDownloadPct = rounded;
    emitProgress(activeSpaceHooks, {
      stage: "downloading",
      progress_pct: rounded,
      message: null,
    });
  });
  onUpdater("update-downloaded", (info) => {
    if (activeTask === null) return;
    const downloaded = String(info?.version ?? "");
    if (!versionIsNewerForTrack(downloaded, currentVersion)) return;
    const expected = activeTask.candidate?.version ?? state.availableVersion;
    if (expected && !versionsMatchForTrack(downloaded, expected)) return;
    activeTask.downloadedFile =
      typeof info.downloadedFile === "string" ? info.downloadedFile : null;
  });
  onElectronUpdater("before-quit-for-update", () => {
    libraryQuitPending = true;
  });
  onUpdater("error", (error) => {
    attributeUpdaterError(error);
  });

  if (autoUpdater) {
    autoUpdater.autoDownload = nightlyTrack ? true : !state.receiveBeta;
    autoUpdater.autoInstallOnAppQuit = false;
    applyChannelConfig(state.receiveBeta);
  }

  const initialPending = isPlainRecord(options.initialPending)
    ? /** @type {Record<string, any>} */ (options.initialPending)
    : null;
  if (initialPending !== null && initialPending.source === "auto") {
    const fromVersion =
      typeof initialPending.fromVersion === "string" && initialPending.fromVersion !== ""
        ? initialPending.fromVersion
        : null;
    const toVersion =
      typeof initialPending.toVersion === "string" && initialPending.toVersion !== ""
        ? initialPending.toVersion
        : null;
    if (fromVersion !== null && toVersion !== null) {
      if (currentVersion === fromVersion) {
        state.autoInstallFailedVersion = toVersion;
        state.autoInstallBlockedReason = "failed";
        persistUpdatePreference();
        notifyAutoInstallBlocked("failed", toVersion);
      } else {
        state.autoInstallFailedVersion = null;
        state.autoInstallBlockedReason = null;
        persistUpdatePreference();
      }
    }
  }

  return {
    getState: snapshot,
    subscribe,
    start,
    stop,
    check,
    download,
    setReceiveBeta,
    setAutoInstall,
    evaluateAutoInstall,
    applySpaceUpdate,
    checkInstallDirWritable,
    install,
    dismiss,
    openReleaseNotes,
    confirmation,
    consumeLibraryQuit() {
      const fromLibrary = libraryQuitPending;
      const failed = fromLibrary && failedLibraryQuit;
      libraryQuitPending = false;
      failedLibraryQuit = false;
      return { fromLibrary, failed };
    },
    dispose() {
      stop();
      listeners.clear();
      for (const [event, callback] of updaterListeners)
        autoUpdater?.removeListener?.(event, callback);
      for (const [event, callback] of electronUpdaterListeners) {
        electronAutoUpdater?.removeListener?.(event, callback);
      }
    },
  };
}

/** Production wiring. Unsupported builds never load electron-updater.
 * @param {UpdaterOptions} [options]
 */
function createDesktopUpdater(options = {}) {
  const fs = options.fs ?? require("node:fs");
  const path = options.path ?? require("node:path");
  // `electron` is expensive to load in a plain Node process (its first
  // require downloads the runtime), so resolve it only when a caller actually
  // needs something the injected options did not supply.
  let electron = options.electron ?? null;
  const loadElectron = options.loadElectron ?? (() => require("electron"));
  const electronApi = () => (electron ??= loadElectron());
  const app = options.app ?? electronApi().app;
  const env = options.env ?? process.env;
  const support =
    options.support ??
    buildSupport(app, env, options.identity ?? null, {
      fs,
      path,
      resourcesPath: options.resourcesPath ?? process.resourcesPath,
    });
  const autoUpdater =
    options.autoUpdater !== undefined
      ? options.autoUpdater
      : support.supported
        ? require("electron-updater").autoUpdater
        : null;
  const electronAutoUpdater =
    options.electronAutoUpdater !== undefined
      ? options.electronAutoUpdater
      : support.supported
        ? (electronApi().autoUpdater ?? null)
        : null;
  // electron-updater logs through this object. It is optional so the state
  // machine keeps running with fakes and in tests.
  if (autoUpdater && options.logger) autoUpdater.logger = options.logger;
  const timers = options.timers ?? {
    setTimeout,
    clearTimeout,
    setInterval,
    clearInterval,
  };
  const powerMonitor =
    options.powerMonitor !== undefined
      ? options.powerMonitor
      : support.supported
        ? (electronApi().powerMonitor ?? null)
        : null;
  const notifyAutoInstall =
    options.notifyAutoInstall ??
    ((kind, version) => {
      if (!support.supported) return;
      const electron = electronApi();
      const Notification = electron?.Notification;
      if (typeof Notification !== "function") return;
      if (typeof Notification.isSupported === "function" && !Notification.isSupported()) return;
      const locale = typeof options.locale === "function" ? options.locale() : options.locale;
      const copy = desktopMessages(locale, options.appName ?? "Neha");
      const body =
        kind === "permission"
          ? copy.autoInstallNotificationPermission(version ?? "")
          : copy.autoInstallNotificationFailed(version ?? "");
      const notification = new Notification({
        title: copy.autoInstallNotificationTitle,
        body,
        silent: true,
      });
      notification?.show?.();
    });
  return createUpdater({
    ...options,
    fs,
    path,
    app,
    env,
    support,
    autoUpdater,
    electronAutoUpdater,
    timers,
    powerMonitor,
    notifyAutoInstall,
    fetch:
      options.fetch ??
      (typeof globalThis.fetch === "function" ? globalThis.fetch.bind(globalThis) : null),
    userDataDir: options.userDataDir ?? (() => app.getPath("userData")),
    spaceHome:
      options.spaceHome ??
      (() => process.env.NEHA_HOME || path.join(app.getPath("userData"), "space")),
    openExternal: options.openExternal ?? ((url) => electronApi().shell.openExternal(url)),
    waitForInstallExit:
      options.waitForInstallExit ??
      ((signal) =>
        /** @type {Promise<void>} */ (
          new Promise((resolve) => {
            if (signal.aborted || typeof app.once !== "function") {
              resolve();
              return;
            }
            const done = () => {
              signal.removeEventListener("abort", done);
              app.removeListener("will-quit", done);
              resolve();
            };
            app.once("will-quit", done);
            signal.addEventListener("abort", done, { once: true });
          })
        )),
  });
}

module.exports = {
  ACK_TIMEOUT_MS,
  AUTO_INSTALL_IDLE_SECONDS,
  AUTO_INSTALL_POLL_MS,
  AUTO_INSTALL_STARTUP_GRACE_MS,
  BACKUP_META_FILE,
  CHECK_INTERVAL_MS,
  CLEANUP_TIMEOUT_MS,
  FIRST_CHECK_MS,
  IDLE_POLL_LIMIT,
  IDLE_POLL_MS,
  IDLE_TIMEOUT_MESSAGE,
  INSTALL_WATCHDOG_MS,
  NIGHTLY_CHECK_INTERVAL_MS,
  NIGHTLY_CHANNEL_URL,
  NIGHTLY_COMMITS_URL,
  PENDING_UPDATE_FILE,
  PENDING_UPDATE_TTL_MS,
  PERMISSION_REQUIRED_MESSAGE,
  RESUME_CHECK_DELAY_MS,
  SPACE_ID_PATTERN,
  STATUS,
  buildSupport,
  compareVersions,
  createDesktopUpdater,
  createUpdater,
  isNewerVersion,
  parseNightlyVersion,
};
