// The shell's IPC surface.
//
// Every channel is authorized here against the view it came from: trusted
// launcher and Spaces pages, a Space's own narrow bridge, or a deployment root
// that gets nothing. A handler only reads its arguments and calls ctx.

const { CHANNELS } = require("./ipc-channels");
const { validLocale } = require("./i18n");
const { spaceEndpoints } = require("./generated/endpoints");
const {
  MAX_LIVE_NOTIFICATIONS,
  allowNotification,
  decorateSpaceTitle,
  notificationFrom,
} = require("./notifications");
const nodePath = require("node:path");
const nodeFs = require("node:fs");
const { Readable } = require("node:stream");
const { pipeline } = require("node:stream/promises");

/**
 * The shared shell every domain module reads and writes: configuration, live
 * state, and the functions the modules call by name. The composition root
 * assembles it from this file and the module exports.
 * @typedef {import("./shell-context").ShellContext} ShellContext
 * @typedef {import("electron").IpcMainInvokeEvent} IpcInvokeEvent
 */

// ------------------------------------------------------- local folder safety ---
//
// Two narrow paths cross from a Space page into this computer: opening a
// folder in the Space's own saved Workspace, and reading a File from the
// Space's own origin. A page never names a local path; the main process
// derives every path from the pairing table, the dialog result, or a File the
// preload resolved. These pure rules are exported for tests.

const MAX_BOT_FOLDER_BYTES = 128;
/** Unicode control characters (C0, DEL, and C1), as Rust's `char::is_control`. */
// biome-ignore lint/suspicious/noControlCharactersInRegex: C0/DEL/C1 control characters are the boundary this name validator rejects.
const CONTROL_CHARACTERS = /[\u0000-\u001f\u007f-\u009f]/;
/** The same class with `g` for `replace`; `test` keeps the non-global regex. */
// biome-ignore lint/suspicious/noControlCharactersInRegex: the same deliberate upload-name boundary with a global flag.
const CONTROL_CHARACTERS_GLOBAL = /[\u0000-\u001f\u007f-\u009f]/g;
const WINDOWS_RESERVED_NAMES = new Set([
  "con",
  "prn",
  "aux",
  "nul",
  "com1",
  "com2",
  "com3",
  "com4",
  "com5",
  "com6",
  "com7",
  "com8",
  "com9",
  "lpt1",
  "lpt2",
  "lpt3",
  "lpt4",
  "lpt5",
  "lpt6",
  "lpt7",
  "lpt8",
  "lpt9",
]);
/** Windows refuses these characters in a file name component. */
const WINDOWS_FORBIDDEN_FILE_CHARACTERS = /[<>:"|?*]/;
const MAX_FILE_NAME_BYTES = 120;
/** Space Files are capped at 100 MB (`neha::file::MAX_FILE_BYTES`). */
const MAX_DOWNLOAD_BYTES = 100_000_000;
const DOWNLOAD_TIMEOUT_MS = 120_000;
/** A whole-Space export streams to disk; this bounds a runaway answer. */
const MAX_SPACE_EXPORT_BYTES = 8 * 1024 * 1024 * 1024;
const SPACE_EXPORT_TIMEOUT_MS = 10 * 60_000;
/** The archive name the native save dialog proposes first. */
const SPACE_EXPORT_DEFAULT_NAME = "neha-space-export.tar.gz";
/**
 * The only extensions `openSpaceFile` hands to the system's default app.
 *
 * Everything else — scripts, installers, shortcuts, `.svg` (active content in
 * a browser context), and names without an extension — is revealed in the file
 * manager instead.
 */
const SAFE_OPEN_EXTENSIONS = new Set([
  // Documents and office files.
  ".pdf",
  ".txt",
  ".md",
  ".markdown",
  ".rtf",
  ".csv",
  ".tsv",
  ".json",
  ".yaml",
  ".yml",
  ".toml",
  ".log",
  ".doc",
  ".docx",
  ".xls",
  ".xlsx",
  ".ppt",
  ".pptx",
  ".odt",
  ".ods",
  ".odp",
  ".pages",
  ".numbers",
  ".key",
  ".epub",
  // Images (never `.svg`, which can carry active content).
  ".png",
  ".jpg",
  ".jpeg",
  ".gif",
  ".webp",
  ".bmp",
  ".tif",
  ".tiff",
  ".heic",
  ".heif",
  ".avif",
  ".ico",
  // Audio and video.
  ".mp3",
  ".wav",
  ".m4a",
  ".flac",
  ".ogg",
  ".aac",
  ".mp4",
  ".mov",
  ".webm",
  ".mkv",
  ".avi",
  // Archives opened only by an extraction tool.
  ".zip",
  ".gz",
  ".tar",
  ".tgz",
  ".7z",
  ".rar",
]);

/** Lowercase only ASCII letters, matching Rust's `eq_ignore_ascii_case`.
 * @param {string} value
 */
function asciiLower(value) {
  return value.replace(/[A-Z]/g, (letter) => letter.toLowerCase());
}

/** The Windows device stem a name would resolve to, before its first dot.
 * @param {string} name
 */
function reservedDeviceStem(name) {
  return asciiLower(name.split(".")[0]).replace(/ +$/, "");
}

/**
 * Whether one bot-directory component is safe on every filesystem.
 *
 * Mirrors `neha::folder::is_safe_bot_folder_name`: non-empty, at most 128
 * UTF-8 bytes, no `/`, `\`, or Windows-illegal characters, no NUL or control
 * characters, not `.` or `..`, does not begin with `.` or end with `.` or a
 * space, is not `shared`, and does not name a Windows reserved device before
 * its first `.` (ignoring spaces before that dot).
 * @param {unknown} name
 * @returns {name is string}
 */
function isSafeBotFolderName(name) {
  if (typeof name !== "string" || name === "") return false;
  if (name === "." || name === "..") return false;
  if (name.startsWith(".") || name.endsWith(".") || name.endsWith(" ")) return false;
  if (/[/\\]/.test(name) || WINDOWS_FORBIDDEN_FILE_CHARACTERS.test(name)) return false;
  if (CONTROL_CHARACTERS.test(name)) return false;
  if (Buffer.byteLength(name, "utf8") > MAX_BOT_FOLDER_BYTES) return false;
  if (asciiLower(name) === "shared") return false;
  return !WINDOWS_RESERVED_NAMES.has(reservedDeviceStem(name));
}

/**
 * One safe, single-segment file name for a downloaded File.
 *
 * Control characters are dropped; path separators and Windows-illegal
 * characters (`<>:"|?*`) become `_`; trailing dots and spaces are removed.
 * A leading dot is kept, so an extension-only name like `.exe` still ends in
 * its extension. An empty result or `.`/`..` falls back to `file`, a Windows
 * reserved device name gets a leading `_`, and a long name is cut to 120
 * UTF-8 bytes while keeping its extension. The cut result is checked for a
 * Windows reserved device name again. The result is always one segment.
 * @param {unknown} value
 */
function safeFileName(value) {
  const raw = typeof value === "string" ? value : "";
  let name = raw
    .replace(CONTROL_CHARACTERS_GLOBAL, "")
    .replace(/[\\/]/g, "_")
    .replace(/[<>:"|?*]/g, "_")
    .trim()
    .replace(/[. ]+$/, "");
  if (name === "" || name === "." || name === "..") return "file";
  name = escapeReservedFileName(name, MAX_FILE_NAME_BYTES);
  return fitSafeFileName(name, MAX_FILE_NAME_BYTES);
}

/**
 * Escapes a Windows reserved device name with a leading `_`.
 *
 * If the escaped name is over `maxBytes`, it is cut again from the end; the
 * leading `_` keeps its stem from being a device name after the cut.
 * @param {string} name
 * @param {number} [maxBytes]
 */
function escapeReservedFileName(name, maxBytes = MAX_FILE_NAME_BYTES) {
  if (!WINDOWS_RESERVED_NAMES.has(reservedDeviceStem(name))) return name;
  const escaped = `_${name}`;
  return Buffer.byteLength(escaped, "utf8") <= maxBytes
    ? escaped
    : truncateFileName(escaped, maxBytes);
}

/**
 * Fits a file name to `maxBytes` and re-checks the Windows device-name rule.
 *
 * A cut can turn a longer stem into a reserved device name, so the escaped
 * result is verified again after truncation.
 * @param {string} name
 * @param {number} [maxBytes]
 */
function fitSafeFileName(name, maxBytes = MAX_FILE_NAME_BYTES) {
  return escapeReservedFileName(truncateFileName(name, maxBytes), maxBytes);
}

/**
 * Cuts a file name to `maxBytes` UTF-8 bytes without splitting a character.
 *
 * The last extension is kept when it is at most 32 bytes; otherwise the whole
 * name is cut. A cut never leaves a trailing dot or space.
 * @param {string} name
 * @param {number} maxBytes
 */
function truncateFileName(name, maxBytes) {
  if (Buffer.byteLength(name, "utf8") <= maxBytes) return name;
  const dot = name.lastIndexOf(".");
  let extension = dot > 0 ? name.slice(dot) : "";
  if (Buffer.byteLength(extension, "utf8") > 32) extension = "";
  const stem = extension === "" ? name : name.slice(0, dot);
  const budget = maxBytes - Buffer.byteLength(extension, "utf8");
  let cut = "";
  let used = 0;
  for (const character of stem) {
    const size = Buffer.byteLength(character, "utf8");
    if (used + size > budget) break;
    cut += character;
    used += size;
  }
  cut = cut.replace(/[. ]+$/, "");
  if (cut === "") return extension === "" ? "file" : `file${extension}`;
  return `${cut}${extension}`;
}

/** Whether a renderer-supplied id is a canonical entity id (UUIDv7).
 * @param {unknown} fileId
 * @returns {fileId is string}
 */
function isValidFileId(fileId) {
  return (
    typeof fileId === "string" &&
    /^[0-9a-f]{8}-[0-9a-f]{4}-7[0-9a-f]{3}-[0-9a-f]{4}-[0-9a-f]{12}$/.test(fileId)
  );
}

/**
 * Whether a displayed or cleaned name has a whitelisted extension and a
 * non-empty stem before it.
 *
 * Both the original `fileName` and the local `safeName` must pass: an
 * extension-only `.pdf` has no stem, and `report.pdf.tool` ends in `.tool`
 * rather than a whitelisted extension.
 * @param {unknown} name
 */
function isOpenableFileName(name) {
  if (typeof name !== "string" || name === "") return false;
  const base = nodePath.basename(name);
  const extension = nodePath.extname(base).toLowerCase();
  if (!SAFE_OPEN_EXTENSIONS.has(extension)) return false;
  const stem = base.slice(0, base.length - extension.length).replace(/[. ]+$/, "");
  return stem !== "" && stem !== "." && stem !== "..";
}

/**
 * The drive or mount point a Workspace path depends on, or null when the
 * path lives on an ordinary internal directory whose parents can be recreated.
 * @param {unknown} workspace
 * @param {string} platform
 */
function mountRootFor(workspace, platform) {
  const value = typeof workspace === "string" ? workspace : "";
  if (platform === "win32") {
    return /^[A-Za-z]:(?:[\\/]|$)/.test(value) ? `${value.slice(0, 2)}\\` : null;
  }
  if (platform === "darwin") {
    const volume = /^\/Volumes\/([^/]+)(?:\/|$)/.exec(value);
    return volume ? `/Volumes/${volume[1]}` : null;
  }
  const media = /^\/media\/([^/]+)\/([^/]+)(?:\/|$)/.exec(value);
  if (media) return `/media/${media[1]}/${media[2]}`;
  const runMedia = /^\/run\/media\/([^/]+)\/([^/]+)(?:\/|$)/.exec(value);
  if (runMedia) return `/run/media/${runMedia[1]}/${runMedia[2]}`;
  const mnt = /^\/mnt\/([^/]+)(?:\/|$)/.exec(value);
  return mnt ? `/mnt/${mnt[1]}` : null;
}

/** Decodes the octal escapes (`\040`, `\011`, `\012`, `\134`) mountinfo uses.
 * @param {string} value
 */
function decodeMountInfoField(value) {
  return value.replace(/\\([0-7]{3})/g, (_match, octal) =>
    String.fromCharCode(Number.parseInt(octal, 8)),
  );
}

/** The mount points the kernel lists in field 5 of `/proc/self/mountinfo`.
 * @param {unknown} text
 */
function parseMountInfo(text) {
  /** @type {Set<string>} */
  const points = new Set();
  for (const line of String(text ?? "").split("\n")) {
    if (line === "") continue;
    const fields = line.split(" ");
    // mountinfo: id parent major:minor root mount_point options ...
    if (fields.length < 5) continue;
    points.add(decodeMountInfoField(fields[4]));
  }
  return points;
}

/** Linux's mount table, or "" when this host has none (for example macOS). */
function readLinuxMountInfo() {
  try {
    return nodeFs.readFileSync("/proc/self/mountinfo", "utf8");
  } catch {
    return "";
  }
}

/** The file-system links behind a path; injectable so tests need no real mount. */
/** @type {{ lstat(target: string): any, realpath(target: string): any }} */
const defaultLinkInfo = {
  lstat: (/** @type {string} */ target) => nodeFs.lstatSync(target),
  realpath: (/** @type {string} */ target) => nodeFs.realpathSync(target),
};

/**
 * The external-mount area a Linux path lives under, or null for an ordinary
 * directory.
 *
 * `/mnt`, `/media`, and `/run/media` are the external-volume bases; a mount
 * may live at the base itself or at any ancestor below it. `label` names the
 * volume a refusal shows — the base plus its first path component — matching
 * the daemon's `linux_volume_anchor`.
 * @param {unknown} workspace
 */
function linuxMountArea(workspace) {
  const parts = String(workspace)
    .split("/")
    .filter((part) => part !== "");
  let base;
  if (parts[0] === "mnt") {
    base = { label: "/mnt", minimum: 1 };
  } else if (parts[0] === "media") {
    base = { label: "/media", minimum: 1 };
  } else if (parts[0] === "run" && parts[1] === "media") {
    base = { label: "/run/media", minimum: 2 };
  } else {
    return null;
  }
  const first = parts[base.minimum];
  return {
    label: first === undefined ? base.label : `${base.label}/${first}`,
    minimum: base.minimum,
  };
}

/** Whether a directory is a real mount: listed in mountinfo or another dev.
 * @param {string} anchor
 * @param {(target: string) => any} statDirectory
 * @param {Set<string>} mountPoints
 * @param {{ realpath(target: string): string }} linkInfo
 */
function mountAttached(anchor, statDirectory, mountPoints, linkInfo) {
  let stats;
  try {
    stats = statDirectory(anchor);
  } catch {
    return false;
  }
  if (!stats || typeof stats.isDirectory !== "function" || !stats.isDirectory()) return false;
  if (mountPoints.has(anchor)) return true;
  try {
    const real = linkInfo.realpath(anchor);
    if (typeof real === "string" && mountPoints.has(real)) return true;
  } catch {
    // A path the OS cannot resolve cannot match canonicalized mount points.
  }
  let parent;
  try {
    parent = statDirectory(nodePath.dirname(anchor));
  } catch {
    return false;
  }
  return Boolean(
    parent &&
      stats.dev !== undefined &&
      stats.dev !== null &&
      parent.dev !== undefined &&
      parent.dev !== null &&
      stats.dev !== parent.dev,
  );
}

/**
 * The message for a missing drive or unmounted volume, or null when reachable.
 *
 * An unplugged drive must not get an empty directory created on the system
 * disk, so this runs before any `mkdir`.
 *
 * Windows needs the drive root to be a directory. macOS needs `/Volumes/<vol>`
 * to be mounted (another device than `/Volumes`, or the current macOS link
 * from `/Volumes/Macintosh HD` to `/`). Linux treats `/mnt`, `/media` and
 * `/run/media` as external-mount areas: a path is reachable only when it or
 * one of its ancestors up to the area's mount base is a real mount, so an
 * ordinary empty directory there is refused. `statDirectory`, `readMountInfo`
 * and `linkInfo` are injectable so the rules can be tested on any host.
 * @param {unknown} workspace
 * @param {string} platform
 * @param {(target: string) => any} statDirectory
 * @param {() => string} [readMountInfo]
 * @param {{ lstat(target: string): any, realpath(target: string): any }} [linkInfo]
 */
function mountProblem(
  workspace,
  platform,
  statDirectory,
  readMountInfo = readLinuxMountInfo,
  linkInfo = defaultLinkInfo,
) {
  const value = typeof workspace === "string" ? workspace : "";
  if (platform === "win32") {
    const root = mountRootFor(value, platform);
    if (root === null) return null;
    const refusal = `The drive ${root} is not connected.`;
    try {
      const stats = statDirectory(root);
      return stats && typeof stats.isDirectory === "function" && stats.isDirectory()
        ? null
        : refusal;
    } catch {
      return refusal;
    }
  }
  if (platform === "darwin") {
    const anchor = mountRootFor(value, platform);
    if (anchor === null) return null;
    const refusal = `The disk ${anchor} is not connected.`;
    let stats;
    try {
      stats = statDirectory(anchor);
    } catch {
      return refusal;
    }
    if (!stats || typeof stats.isDirectory !== "function" || !stats.isDirectory()) return refusal;
    // `/Volumes/Macintosh HD` is a symlink to `/` on current macOS; it names
    // the boot volume rather than an unmounted disk.
    try {
      const link = linkInfo.lstat(anchor);
      if (
        link &&
        typeof link.isSymbolicLink === "function" &&
        link.isSymbolicLink() &&
        linkInfo.realpath(anchor) === "/"
      ) {
        return null;
      }
    } catch {
      // Not a link we can inspect; fall through to the device comparison.
    }
    let volumes;
    try {
      volumes = statDirectory("/Volumes");
    } catch {
      return refusal;
    }
    if (!volumes || typeof volumes.isDirectory !== "function" || !volumes.isDirectory()) {
      return refusal;
    }
    return stats.dev !== undefined && stats.dev !== null && stats.dev !== volumes.dev
      ? null
      : refusal;
  }
  const area = linuxMountArea(value);
  if (area === null) return null;
  const refusal = `The disk ${area.label} is not connected.`;
  const parts = value.split("/").filter((part) => part !== "");
  const mountPoints = parseMountInfo(readMountInfo());
  for (let count = parts.length; count >= area.minimum; count -= 1) {
    const anchor = `/${parts.slice(0, count).join("/")}`;
    if (mountAttached(anchor, statDirectory, mountPoints, linkInfo)) return null;
  }
  return refusal;
}

/** Whether `child` is `parent` or sits below it once both are resolved.
 * @param {string} parent
 * @param {string} child
 */
function isPathInside(parent, child) {
  const relative = nodePath.relative(parent, child);
  return (
    relative === "" ||
    (relative !== ".." &&
      !relative.startsWith(`..${nodePath.sep}`) &&
      !nodePath.isAbsolute(relative))
  );
}

/**
 * @param {import("./shell-context").ShellDeps} deps
 */
function createIpc({ ctx, electron, lib }) {
  const { dialog, ipcMain, session, shell, Notification } = electron;
  const { URL, fs, localComputerId, pairingWorkspace, path, randomBytes, selection } = lib;
  // Notifications the User has not dismissed yet; the operating system may
  // collect an object the main process no longer holds. The set is bounded so
  // a page that notifies repeatedly cannot grow it.
  const liveNotifications = new Set();
  // Recent notifications by Space, Chat, and title; the page supplies the
  // words, so the shell bounds and rate limits them.
  const notifiedAt = new Map();
  /**
   * @param {unknown} sender
   */
  function keyOf(sender) {
    for (const entry of ctx.spaces.values()) {
      if (entry.view?.webContents === sender) return entry.key;
    }
    return null;
  }

  /**
   * Whether this Space is the Local Space or a Space already paired to this
   * machine. A pairing record names the Space's origin, so every call reads the
   * saved pairing instead of trusting a cached flag.
   * @param {string} key
   */
  function mayPickLocalFolder(key) {
    if (key === selection.LOCAL_KEY) return true;
    const origin = ctx.spaceOriginFor(key);
    if (origin === null || origin === undefined) return false;
    for (const file of [ctx.computerConfigFile(), ctx.cliComputerConfigFile()]) {
      if (!file) continue;
      if (localComputerId(ctx.binaryPath(), file, origin)) return true;
    }
    return false;
  }

  /** The deployment root a sender's saved Space owns, never a renderer claim.
   * @param {unknown} sender
   */
  function rootForSender(sender) {
    const key = ctx.keyOf(sender);
    if (key === null) return null;
    const root = selection.savedRootFor(ctx.model, key) ?? ctx.spaces.get(key)?.handoffRoot ?? null;
    return root === null ? null : { key, root };
  }

  /**
   * @param {unknown} sender
   */
  function isTrustedPage(sender) {
    if (ctx.launcherView && ctx.launcherView.webContents === sender) return true;
    if (ctx.pickerView && ctx.pickerView.webContents === sender) return true;
    if (ctx.errorView && ctx.errorView.webContents === sender) return true;
    return false;
  }

  /**
   * Whether the event's frame is its webContents' main frame.
   *
   * The frame itself is required: no fallback to the webContents URL (a
   * subframe's message must not borrow its page's identity), and its routing
   * and process must be those of the webContents' main frame. Electron copies
   * the main frame's identity onto a frame that was recreated, so equal ids
   * count as the same frame.
   * @param {IpcInvokeEvent} event
   */
  function isMainFrameSender(event) {
    const frame = event.senderFrame;
    if (!frame) return false;
    if (typeof frame.isDestroyed === "function" && frame.isDestroyed()) return false;
    const mainFrame = event.sender.mainFrame;
    if (!mainFrame) return false;
    if (frame !== mainFrame) {
      const sameProcess =
        typeof frame.processId === "number" &&
        typeof mainFrame.processId === "number" &&
        frame.processId === mainFrame.processId;
      const sameRouting =
        typeof frame.routingId === "number" &&
        typeof mainFrame.routingId === "number" &&
        frame.routingId === mainFrame.routingId;
      if (!sameProcess || !sameRouting) return false;
    }
    return true;
  }

  /**
   * Whether an event comes from the main frame of a trusted `neha:` page.
   *
   * The frame's own URL must be this shell's `neha:` scheme and `ui` host.
   * @param {IpcInvokeEvent} event
   */
  function isTrustedUiSender(event) {
    if (!ctx.isTrustedPage(event.sender)) return false;
    if (typeof event.senderFrame?.url !== "string") return false;
    if (!isMainFrameSender(event)) return false;
    try {
      const parsed = new URL(event.senderFrame.url);
      return parsed.protocol === `${ctx.UI_SCHEME}:` && parsed.hostname === "ui";
    } catch {
      return false;
    }
  }

  /**
   * Whether an event comes from the trusted Local Space recovery page.
   * @param {IpcInvokeEvent} event
   */
  function isRecoveryPageSender(event) {
    if (!ctx.launcherView || ctx.launcherView.webContents !== event.sender) return false;
    try {
      return new URL(String(event.senderFrame?.url ?? "")).searchParams.get("recovery") === "1";
    } catch {
      return false;
    }
  }

  /**
   * Whether an event comes from the main frame of one of this shell's Spaces.
   *
   * Fail-closed: the sender must be a Space this shell created, and the event
   * must name that page's own main frame. A missing `senderFrame` or `mainFrame`,
   * a destroyed frame, and a subframe (different routing id) all refuse, so an
   * iframe cannot borrow its page's preferences bridge.
   * @param {IpcInvokeEvent} event
   */
  function isSpaceMainFrameSender(event) {
    return ctx.keyOf(event.sender) !== null && isMainFrameSender(event);
  }

  /**
   * Whether the event's own frame is alive and still shows the origin belonging
   * to `key`.
   *
   * The frame is read from the event rather than from any cached page URL: a
   * page that navigated while a native dialog was open is no longer the page
   * that asked for it.
   * @param {IpcInvokeEvent} event
   * @param {string} key
   */
  function senderFrameBelongsToSpace(event, key) {
    const frame = event.senderFrame;
    if (!frame) return false;
    if (typeof frame.isDestroyed === "function" && frame.isDestroyed()) return false;
    if (typeof frame.url !== "string" || frame.url === "") return false;
    const origin = ctx.spaceOriginFor(key);
    if (typeof origin !== "string" || origin === "") return false;
    return selection.originKey(frame.url) === origin;
  }

  /**
   * Whether a Space page may open the native folder picker now: its own main
   * frame is on the Space's origin, the window shows that Space and is visible
   * (not hidden to the tray or Dock), and this machine can pick a folder for it
   * at all.
   * @param {IpcInvokeEvent} event
   * @param {string} key
   */
  function mayOpenFolderPickerNow(event, key) {
    if (!isSpaceMainFrameSender(event)) return false;
    const frame = event.senderFrame;
    if (!frame || (typeof frame.isDestroyed === "function" && frame.isDestroyed())) return false;
    if (ctx.activeKey !== key || ctx.rootActive) return false;
    if (ctx.mainWindow && (ctx.mainWindow.isDestroyed() || !ctx.mainWindow.isVisible()))
      return false;
    if (!senderFrameBelongsToSpace(event, key)) return false;
    return mayPickLocalFolder(key);
  }

  /**
   * Whether an event comes from the active Space's own main frame.
   *
   * File open and Save As belong to the Space the User is looking at: the
   * frame must be that Space's own origin and the window must not show another
   * Space or a deployment root. Pairing this machine is not required: a signed-in
   * Hosted Space's own Files are still its own.
   * @param {IpcInvokeEvent} event
   * @param {string | null} key
   */
  function mayUseSpaceFilesNow(event, key) {
    if (key === null || ctx.keyOf(event.sender) !== key) return false;
    if (!isSpaceMainFrameSender(event)) return false;
    if (ctx.activeKey !== key || ctx.rootActive) return false;
    // A page hidden to the tray or Dock must not open or reveal a local File.
    if (ctx.mainWindow && (ctx.mainWindow.isDestroyed() || !ctx.mainWindow.isVisible()))
      return false;
    return senderFrameBelongsToSpace(event, key);
  }

  /**
   * The Workspace the pairing table saves for one Space.
   *
   * A Local Space opens its default before the first pairing; every other
   * Space must have a saved pairing, which `mayPickLocalFolder` already
   * required. The renderer never names this path.
   * @param {string} key
   */
  function authoritativeWorkspace(key) {
    const origin = ctx.spaceOriginFor(key);
    if (typeof origin !== "string" || origin === "") return null;
    for (const file of [ctx.computerConfigFile(), ctx.cliComputerConfigFile()]) {
      if (!file) continue;
      try {
        const saved = pairingWorkspace(ctx.binaryPath(), file, origin);
        if (saved !== null) return saved;
      } catch (error) {
        ctx.log("the saved Workspace could not be read:", messageOf(error));
      }
    }
    return key === selection.LOCAL_KEY ? ctx.localComputerWorkspace() : null;
  }

  /** The private profile directory that holds Files opened from Spaces. */
  function openedFilesRoot() {
    return path.join(ctx.userDataDir(), "opened-files");
  }

  /** Removes Files left from an earlier open; called at startup and quit. */
  function clearOpenedFiles() {
    try {
      fs.rmSync(openedFilesRoot(), { recursive: true, force: true });
    } catch {
      // A profile that cannot be cleared must not block startup or quit.
    }
  }

  /**
   * The mount-point refusal for one Workspace, or null when reachable.
   *
   * A path and its real target are both checked, as the daemon does: a Workspace
   * named through a link into an unmounted volume is still unreachable.
   * @param {unknown} workspace
   */
  function workspaceMountProblem(workspace) {
    const value = typeof workspace === "string" ? workspace : "";
    const stat = (/** @type {string} */ value) => fs.statSync(value);
    const problem = mountProblem(value, process.platform, stat);
    if (problem !== null) return problem;
    let resolved;
    try {
      resolved = fs.realpathSync(value);
    } catch {
      return null;
    }
    if (resolved === value) return null;
    return mountProblem(resolved, process.platform, stat);
  }

  /**
   * Creates `directory` as a private 0700 directory, refusing a link or a
   * directory this user cannot secure: the shared temp root is predictable, so
   * another local account could pre-create it.
   * @param {string} directory
   */
  function ensurePrivateDirectory(directory) {
    fs.mkdirSync(directory, { recursive: true, mode: 0o700 });
    const stats = fs.lstatSync(directory);
    if (stats.isSymbolicLink() || !stats.isDirectory()) {
      throw new Error("the opened-File directory is not a directory");
    }
    try {
      fs.chmodSync(directory, 0o700);
    } catch (error) {
      if (process.platform !== "win32") throw error;
    }
  }

  /** The body of a download as a Node stream, whether web or iterable.
   * @param {unknown} body
   * @returns {any}
   */
  function bodyStream(body) {
    const candidate = /** @type {any} */ (body);
    if (candidate && typeof candidate.getReader === "function") return Readable.fromWeb(candidate);
    if (candidate && typeof candidate[Symbol.asyncIterator] === "function") return candidate;
    throw new Error("the download had no body");
  }

  /** Streams a download into a new 0600 file, bounded in bytes and time.
   * @param {Response} response
   * @param {string} target
   * @param {AbortSignal} signal
   * @param {number} [maxBytes]
   */
  async function writeDownload(response, target, signal, maxBytes = MAX_DOWNLOAD_BYTES) {
    const declared = Number(response.headers?.get?.("content-length") ?? "");
    if (Number.isFinite(declared) && declared > maxBytes) {
      try {
        await response.body?.cancel?.();
      } catch {}
      throw new Error("the download is larger than the limit");
    }
    let bytes = 0;
    await pipeline(
      bodyStream(response.body),
      /** @param {AsyncIterable<any>} chunks */
      async function* (chunks) {
        for await (const chunk of chunks) {
          bytes += chunk?.byteLength ?? chunk?.length ?? 0;
          if (bytes > maxBytes) throw new Error("the download is larger than the limit");
          yield chunk;
        }
      },
      fs.createWriteStream(target, { flags: "wx", mode: 0o600 }),
      signal ? { signal } : {},
    );
  }

  /**
   * Fetches one resource from the Space's own origin with this page's session.
   *
   * The origin comes from the shell's saved Space, never from the renderer;
   * redirects are refused so the session cookie cannot follow a cross-origin
   * answer. The response body stays a stream for the caller to write to disk.
   * @param {IpcInvokeEvent} event
   * @param {string} key
   * @param {string} route
   * @param {string} accept
   * @param {number} timeoutMs
   */
  async function downloadSpaceResource(event, key, route, accept, timeoutMs) {
    const origin = ctx.spaceOriginFor(key);
    if (typeof origin !== "string" || origin === "") throw new Error("this Space has no origin");
    let parsed;
    try {
      parsed = new URL(origin);
    } catch {
      throw new Error("the Space origin is not usable");
    }
    if (parsed.protocol !== "http:" && parsed.protocol !== "https:") {
      throw new Error("the Space origin is not HTTP");
    }
    const senderSession = event.sender?.session;
    const fetcher =
      senderSession && typeof senderSession.fetch === "function"
        ? senderSession
        : session.defaultSession;
    const signal = AbortSignal.timeout(timeoutMs);
    const response = await fetcher.fetch(`${parsed.origin}${route}`, {
      redirect: "error",
      headers: { accept },
      signal,
    });
    if (!response.ok || !response.body) {
      throw new Error(`the Space answered ${response.status}`);
    }
    return { response, signal };
  }

  /**
   * Downloads one File from the Space's own origin with this page's session.
   *
   * The origin comes from the shell's saved Space, never from the renderer;
   * redirects are refused so the session cookie cannot follow a cross-origin
   * answer.
   * @param {IpcInvokeEvent} event
   * @param {string} key
   * @param {string} fileId
   */
  async function downloadSpaceFile(event, key, fileId) {
    return downloadSpaceResource(
      event,
      key,
      spaceEndpoints.filesById(fileId),
      "*/*",
      DOWNLOAD_TIMEOUT_MS,
    );
  }

  /**
   * Downloads this Space's verified export archive from its own origin with
   * this page's session. The archive is a gzip tar stream and can be large, so
   * callers write it to disk instead of buffering it.
   * @param {IpcInvokeEvent} event
   * @param {string} key
   */
  async function downloadSpaceExport(event, key) {
    return downloadSpaceResource(
      event,
      key,
      spaceEndpoints.spaceExport,
      "application/gzip",
      SPACE_EXPORT_TIMEOUT_MS,
    );
  }

  /**
   * Downloads one Chat's or readable Group's Markdown export from this Space.
   * @param {IpcInvokeEvent} event
   * @param {string} key
   * @param {string} chatId
   */
  async function downloadChatExport(event, key, chatId) {
    return downloadSpaceResource(
      event,
      key,
      spaceEndpoints.chatsByChatExport(chatId),
      "text/markdown, text/plain, */*",
      DOWNLOAD_TIMEOUT_MS,
    );
  }

  /** The Markdown name the native save dialog proposes for a Chat export.
   * @param {unknown} value
   */
  function chatExportFileName(value) {
    const requested =
      typeof value === "string" && value.trim() !== "" ? value.trim() : "neha-chat-export.md";
    const named = /\.md$/i.test(requested) ? requested : `${requested}.md`;
    return safeFileName(named);
  }

  /** The archive name the native dialog proposes: one safe `.tar.gz` file name.
   * @param {unknown} value
   */
  function spaceExportFileName(value) {
    const requested =
      typeof value === "string" && value.trim() !== "" ? value.trim() : SPACE_EXPORT_DEFAULT_NAME;
    const named = /\.tar\.gz$/i.test(requested) ? requested : `${requested}.tar.gz`;
    return safeFileName(named);
  }

  /**
   * The companion window role for one main-frame `neha:` UI event, or null.
   * The main-frame and scheme check runs once for every companion IPC handler.
   * @param {IpcInvokeEvent} event
   * @returns {"bar" | "orb" | "picker" | null}
   */
  function companionSenderRole(event) {
    const role = ctx.companionWindowRole?.(event.sender);
    if (!role || !isMainFrameSender(event)) return null;
    // Navigation cannot promote an Orb or Picker to a Bar.
    const page = event.senderFrame?.url?.split("?", 1)[0];
    return page === `${ctx.UI_SCHEME}://ui/companion-${role}.html` ? role : null;
  }

  /** @param {IpcInvokeEvent} event */
  function isCompanionUiSender(event) {
    return companionSenderRole(event) !== null;
  }

  // Every action each companion document actually sends. A compromised overlay
  // cannot invoke another surface's actions.
  /** @type {Record<"bar" | "orb" | "picker", Set<string>>} */
  const COMPANION_ACTIONS = {
    bar: new Set([
      "cancelDictation",
      "closeBar",
      "endBarDrag",
      "moveBar",
      "openChat",
      "openExternal",
      "openMain",
      "openSettings",
      "pickerCancel",
      "pickerOpenSettings",
      "pickerRemoveContext",
      "pickerToggle",
      "resetBarPosition",
      "resizeBar",
      "selectBot",
      "sendMessage",
      "setBarDictating",
      "setBarDrafting",
      "setBarPinned",
      "setVoiceMuted",
      "startBarDrag",
      "startVoice",
      "stopVoice",
      "stopReply",
      "switchSpace",
      "transcribeDictation",
    ]),
    orb: new Set(["moveOrb", "openOrbMenu", "saveOrbPosition", "startOrbDrag", "toggleBarFromOrb"]),
    picker: new Set([
      "pickerCancel",
      "pickerHover",
      "pickerSelect",
      "pickerSelectRect",
      "pickerStep",
      "setPickerDragging",
    ]),
  };

  /**
   * @param {"bar" | "orb" | "picker"} role
   * @param {unknown} action
   */
  function isCompanionActionAllowed(role, action) {
    const type =
      action && typeof action === "object" ? /** @type {{ type?: unknown }} */ (action).type : null;
    return typeof type === "string" && COMPANION_ACTIONS[role].has(type);
  }

  /** The one check every preference handler applies before reading or writing.
   * @param {IpcInvokeEvent} event
   */
  function isPreferenceSender(event) {
    return isTrustedUiSender(event) || isSpaceMainFrameSender(event);
  }

  /** Updater IPC is trusted-page-only and still checks the sender frame's scheme.
   * @param {IpcInvokeEvent} event
   */
  function isUpdaterSender(event) {
    return isTrustedUiSender(event);
  }

  /** The deployment root the picker may open: its current Space first, then a recorded root. */
  function pickerRoot() {
    const active = ctx
      .spaceEntries()
      .spaces.find((/** @type {{ active?: boolean, key: string }} */ space) => space.active);
    if (active) {
      const root = selection.savedRootFor(ctx.model, active.key);
      if (root !== null) return { root, key: active.key };
    }
    for (const value of [...(ctx.model.roots ?? [])].reverse()) {
      const root = selection.normalizedRoot(value);
      if (root !== null) return { root, key: null };
    }
    return null;
  }

  /** @param {unknown} error */
  function messageOf(error) {
    return /** @type {{ message?: string }} */ (error)?.message || String(error);
  }

  /**
   * Starts the system-browser sign-in when the deployment asks for one, then
   * saves the Space. Shared by the launcher and the Spaces picker so both wait
   * on the same remote-login flow.
   * @param {string} target
   * @param {(() => boolean) | null} [stillWanted]
   */
  async function connectRemoteSpace(target, stillWanted = null) {
    const classified = selection.classifySpaceInput(target);
    if (classified !== null && classified.kind === "direct") {
      // A connect code or a mixed link's #p2p= pairs this computer through
      // `neha bridge`; no browser sign-in is involved. The code stays in the
      // shell and the bridge's private file, never in a URL or a log line.
      if (stillWanted !== null && !stillWanted()) return { ok: false };
      try {
        const result = await ctx.pairDirectSpace(classified.code, stillWanted);
        if (!result || result.ok !== true) return { ok: false };
        return { ok: true };
      } catch (error) {
        ctx.log("could not connect to the direct Space:", messageOf(error));
        return { ok: false, code: "spaces.add.failed", message: messageOf(error) };
      }
    }
    const token = {};
    try {
      const began = await ctx.beginRemoteConnect(target, token);
      if (began.status === "superseded") return { ok: false };
      if (stillWanted !== null && !stillWanted()) {
        // The caller went away while the Space was probed: stop only this
        // request's browser wait and never switch to the Space it would add.
        if (began.status === "waiting") ctx.cancelRemoteLogin(token);
        return { ok: false };
      }
      if (began.status === "waiting") {
        return { ok: false, waiting: true, host: began.host };
      }
      if (began.status === "failed") {
        return {
          ok: false,
          code: "spaces.add.browser_failed",
          message: "the browser did not open",
        };
      }
      await ctx.addRemoteSpace(target, began.bootstrap);
      return { ok: true };
    } catch (error) {
      ctx.logLoadError("could not connect to the Space", selection.originKey(target), error);
      return { ok: false, code: "spaces.add.failed", message: messageOf(error) };
    }
  }

  /**
   * Shows one native OS notification for a Space, shared between resident Space
   * pages (`desktop:space-notify`) and the lightweight non-resident Space
   * monitor (`space-monitor.js`). Both paths share the same rate-limit table,
   * live notification retention cap, and click-to-open navigation handler.
   *
   * @param {string} key
   * @param {unknown} payload
   * @param {{ spaceLabel?: string }} [options]
   */
  function showSpaceNotification(key, payload, options = {}) {
    if (typeof Notification !== "function" || !Notification.isSupported()) return false;
    const parsed = notificationFrom(payload);
    if (parsed === null) return false;
    const { title: rawTitle, body, chat, thread, message } = parsed;
    if (!allowNotification(notifiedAt, key, chat, rawTitle, Date.now())) return false;
    const title = options.spaceLabel ? decorateSpaceTitle(rawTitle, options.spaceLabel) : rawTitle;
    const notification = new Notification({ title, body });
    liveNotifications.add(notification);
    while (liveNotifications.size > MAX_LIVE_NOTIFICATIONS) {
      const oldest = liveNotifications.values().next().value;
      if (oldest === undefined) break;
      liveNotifications.delete(oldest);
    }
    const forget = () => liveNotifications.delete(notification);
    notification.on("close", forget);
    notification.on("failed", forget);
    notification.on("click", async () => {
      forget();
      ctx.showMainWindow();
      try {
        // A recycled Space is recreated here; never read the old entry.
        await ctx.showSpace(key);
      } catch (error) {
        ctx.logLoadError("cannot open that Space", key, error);
      }
      if (ctx.rootActive) return;
      const view = ctx.spaces.get(key)?.view;
      if (view && !view.webContents.isDestroyed()) {
        const target = thread ? { chat, thread, message } : { chat, message };
        view.webContents.send(CHANNELS.notificationOpen, target);
      }
    });
    // Constructing a Notification only prepares it; the operating system shows
    // nothing until this call.
    notification.show();
    return true;
  }

  function registerIpc() {
    ipcMain.handle(CHANNELS.hostedRoot, async (/** @type {IpcInvokeEvent} */ event) => {
      return ctx.rootForSender(event.sender)?.root ?? null;
    });

    ipcMain.handle(CHANNELS.openYourSpaces, async (/** @type {IpcInvokeEvent} */ event) => {
      const source = ctx.rootForSender(event.sender);
      if (source === null) {
        return {
          ok: false,
          code: "spaces.root.missing",
          message: "this page has no deployment root",
        };
      }
      try {
        await ctx.openRoot(source.root, `${source.root}/console`, source.key);
        return { ok: true };
      } catch (error) {
        return { ok: false, code: "spaces.root.open_failed", message: messageOf(error) };
      }
    });

    ipcMain.handle(CHANNELS.spacesRoot, (/** @type {IpcInvokeEvent} */ event) => {
      if (!ctx.isTrustedPage(event.sender)) return null;
      return ctx.pickerRoot()?.root ?? null;
    });

    ipcMain.handle(CHANNELS.spacesOpenRoot, async (/** @type {IpcInvokeEvent} */ event) => {
      if (!ctx.isTrustedPage(event.sender)) return { ok: false };
      const target = ctx.pickerRoot();
      if (target === null) {
        return {
          ok: false,
          code: "spaces.root.missing",
          message: "this app has no deployment root",
        };
      }
      try {
        await ctx.openRoot(target.root, `${target.root}/console`, target.key);
        ctx.closePicker();
        return { ok: true };
      } catch (error) {
        return { ok: false, code: "spaces.root.open_failed", message: messageOf(error) };
      }
    });

    ipcMain.handle(CHANNELS.chooseLocal, async (/** @type {IpcInvokeEvent} */ event) => {
      if (!ctx.isTrustedPage(event.sender)) return { ok: false };
      try {
        // This machine is the Local Space's execution environment: opening the
        // Space always starts its Local Computer.
        await ctx.openLocalSpace();
        return { ok: true };
      } catch (error) {
        ctx.logLoadError("the local Space did not open", selection.LOCAL_KEY, error);
        void ctx.stopController(ctx.computerController(selection.LOCAL_KEY), { force: true });
        await ctx.stopSpace();
        ctx.localUrl = null;
        ctx.localOrigin = null;
        const fromRecovery = isRecoveryPageSender(event);
        if (ctx.localSpaceRecovery?.spaceRefused === true) {
          // A recovery page that is already open owns the refusal and shows
          // the returned error inline; only another trusted page navigates.
          if (!fromRecovery) ctx.showLocalRecovery();
        } else if (!fromRecovery) {
          await ctx.showLauncher();
          ctx.showLocalStartFailure(error);
        }
        return { ok: false, code: "local.start_failed", message: messageOf(error) };
      }
    });

    ipcMain.handle(
      CHANNELS.connectRemote,
      async (/** @type {IpcInvokeEvent} */ event, /** @type {unknown} */ url) => {
        if (!ctx.isTrustedPage(event.sender)) return { ok: false };
        // A Space whose root has no session signs in through the browser: the
        // shell's own view cannot finish a cross-origin provider redirect.
        return connectRemoteSpace(String(url));
      },
    );

    // The browser approval a remote sign-in waits on. The launcher learns the
    // outcome so it can explain a refusal; an approval replaces this page.
    ipcMain.handle(CHANNELS.remoteLoginWait, (/** @type {IpcInvokeEvent} */ event) => {
      if (!isTrustedUiSender(/** @type {IpcInvokeEvent} */ event)) return { status: "idle" };
      return ctx.waitRemoteLogin();
    });

    ipcMain.handle(CHANNELS.remoteLoginCancel, (/** @type {IpcInvokeEvent} */ event) => {
      if (!isTrustedUiSender(/** @type {IpcInvokeEvent} */ event)) return { status: "idle" };
      return ctx.cancelRemoteLogin();
    });

    // A trusted load-error page's two ways out. The page names no target: the
    // shell retries the Space or deployment root that failed, or returns to
    // the saved Space list.
    ipcMain.handle(CHANNELS.errorRetry, async (/** @type {IpcInvokeEvent} */ event) => {
      if (!isTrustedUiSender(/** @type {IpcInvokeEvent} */ event)) return { ok: false };
      try {
        return { ok: (await ctx.retryLoadError()) !== false };
      } catch (error) {
        return { ok: false, message: messageOf(error) };
      }
    });

    ipcMain.handle(CHANNELS.errorOpenLauncher, (/** @type {IpcInvokeEvent} */ event) => {
      if (!isTrustedUiSender(/** @type {IpcInvokeEvent} */ event)) return { ok: false };
      try {
        ctx.showLauncher();
        return { ok: true };
      } catch (error) {
        return { ok: false, message: messageOf(error) };
      }
    });

    // Remote Access belongs to the trusted launcher. Its probe runs here, in the
    // main process, and its configuration never crosses into a Space page.
    ipcMain.handle(CHANNELS.remoteAccess, (/** @type {IpcInvokeEvent} */ event) => {
      if (!isTrustedUiSender(/** @type {IpcInvokeEvent} */ event)) return null;
      return ctx.remoteAccessView();
    });

    ipcMain.handle(
      CHANNELS.remoteAccessSet,
      async (/** @type {IpcInvokeEvent} */ event, /** @type {unknown} */ config) => {
        if (!isTrustedUiSender(/** @type {IpcInvokeEvent} */ event)) {
          return {
            ok: false,
            code: "remote_access.forbidden",
            message: "this page cannot change Remote Access",
          };
        }
        try {
          return await ctx.setRemoteAccess(config);
        } catch (error) {
          return {
            ok: false,
            code: "remote_access.save_failed",
            message:
              /** @type {{ message?: string }} */ (error)?.message ||
              "Remote Access could not be saved",
          };
        }
      },
    );

    ipcMain.handle(
      CHANNELS.remoteAccessTest,
      async (/** @type {IpcInvokeEvent} */ event, /** @type {unknown} */ origin) => {
        if (!isTrustedUiSender(/** @type {IpcInvokeEvent} */ event))
          return { ok: false, reason: "invalid" };
        return ctx.testRemoteAccess(origin);
      },
    );

    // A trusted launcher's primary "Show phone pairing QR" action opens the
    // Local Space's pairing dialog through the same path as the native menu.
    ipcMain.handle(
      CHANNELS.remoteAccessShowPairing,
      async (/** @type {IpcInvokeEvent} */ event) => {
        if (!isTrustedUiSender(/** @type {IpcInvokeEvent} */ event)) {
          return { ok: false, code: "pairing.forbidden" };
        }
        try {
          const result = await ctx.connectPhoneFromMenu();
          if (!result || typeof result.ok !== "boolean") {
            return { ok: false, code: "pairing.open_failed" };
          }
          // A refusal already carries its code from the pairing path; a mock
          // or legacy answer without one still gets the operation-level code
          // instead of dropping it.
          if (result.ok === false && typeof result.code !== "string") {
            return { ...result, code: "pairing.open_failed" };
          }
          return result;
        } catch {
          return { ok: false, code: "pairing.open_failed" };
        }
      },
    );

    // The trusted pages' list. A Space page never reaches these.
    ipcMain.handle(CHANNELS.spacesList, async (/** @type {IpcInvokeEvent} */ event) => {
      if (!ctx.isTrustedPage(event.sender)) return { spaces: [], last: null };
      const answer = ctx.spaceEntries();
      void ctx.syncCatalog().then((/** @type {boolean} */ changed) => {
        if (changed) ctx.refreshSpaceLists();
      });
      return answer;
    });

    ipcMain.handle(
      CHANNELS.spacesOpen,
      async (/** @type {IpcInvokeEvent} */ event, /** @type {unknown} */ key) => {
        if (!ctx.isTrustedPage(event.sender)) return;
        ctx.closePicker();
        const target = String(key);
        try {
          await ctx.showSpace(target);
        } catch (error) {
          ctx.logLoadError("cannot open that Space", target, error);
          if (target === selection.LOCAL_KEY) {
            if (ctx.localSpaceRecovery?.spaceRefused === true) {
              ctx.showLocalRecovery();
            } else {
              ctx.showLocalStartFailure(error);
              await ctx.showLauncher();
            }
          } else {
            await ctx.showLauncher();
          }
        }
      },
    );

    ipcMain.handle(
      CHANNELS.spacesAdd,
      async (/** @type {IpcInvokeEvent} */ event, /** @type {unknown} */ url) => {
        if (!ctx.isTrustedPage(event.sender)) return { ok: false };
        // A request from the picker belongs to that open picker; one from the
        // launcher page keeps the shared path without picker ownership.
        const picker =
          ctx.pickerView && ctx.pickerView.webContents === event.sender ? ctx.pickerView : null;
        const pickerGeneration = ctx.pickerGeneration;
        const ownsPicker =
          picker === null
            ? null
            : () =>
                ctx.pickerOpen &&
                ctx.pickerView === picker &&
                ctx.pickerGeneration === pickerGeneration;
        const result = await connectRemoteSpace(String(url), ownsPicker);
        if (result.ok && (ownsPicker === null || ownsPicker())) {
          ctx.closePicker();
          ctx.installMenu();
        }
        return result;
      },
    );

    ipcMain.handle(
      CHANNELS.spacesRemove,
      async (/** @type {IpcInvokeEvent} */ event, /** @type {unknown} */ key) => {
        if (!ctx.isTrustedPage(event.sender)) return { ok: false };
        const result = await ctx.removeSpace(String(key));
        ctx.installMenu();
        return result;
      },
    );

    ipcMain.handle(
      CHANNELS.spacesRename,
      async (
        /** @type {IpcInvokeEvent} */ event,
        /** @type {unknown} */ key,
        /** @type {unknown} */ label,
      ) => {
        if (!ctx.isTrustedPage(event.sender)) return { ok: false };
        const result = ctx.renameSpace(String(key), String(label ?? ""));
        ctx.installMenu();
        return result;
      },
    );

    ipcMain.handle(CHANNELS.spacesSync, async (/** @type {IpcInvokeEvent} */ event) => {
      if (!ctx.isTrustedPage(event.sender)) return { ok: false };
      const changed = await ctx.syncCatalog(true);
      if (changed) ctx.refreshSpaceLists();
      return { ok: true, changed };
    });

    ipcMain.handle(CHANNELS.spacesClose, (/** @type {IpcInvokeEvent} */ event) => {
      if (!ctx.isTrustedPage(event.sender)) return;
      ctx.closePicker();
    });

    // The trusted recovery page's three methods. They are only reachable from
    // the trusted launcher's main frame; a Space page, a deployment root, or a
    // subframe never receives them from the preload either.
    ipcMain.handle(CHANNELS.localRecoveryState, (/** @type {IpcInvokeEvent} */ event) => {
      if (!isTrustedUiSender(/** @type {IpcInvokeEvent} */ event)) return null;
      return ctx.localRecoveryState();
    });

    ipcMain.handle(
      CHANNELS.localRecoveryRestore,
      async (/** @type {IpcInvokeEvent} */ event, /** @type {unknown} */ confirmation) => {
        if (!isTrustedUiSender(/** @type {IpcInvokeEvent} */ event)) {
          return { ok: false, code: "local_recovery.forbidden" };
        }
        try {
          return await ctx.restoreLocalSpaceBackup(confirmation);
        } catch (error) {
          ctx.log("the Local Space backup could not be restored:", messageOf(error));
          return { ok: false, code: "local_recovery.restore_failed" };
        }
      },
    );

    ipcMain.handle(CHANNELS.localRecoveryOpenLogs, async (/** @type {IpcInvokeEvent} */ event) => {
      if (!isTrustedUiSender(/** @type {IpcInvokeEvent} */ event)) {
        return { ok: false, code: "local_recovery.forbidden" };
      }
      try {
        return await ctx.openLogsFolder();
      } catch {
        return { ok: false, code: "local_recovery.logs_failed" };
      }
    });

    // The language and time zone are this computer's settings, so only the
    // trusted pages and a Space's main frame may read or change them. A disk
    // failure is reported as a refusal instead of an uncaught IPC rejection.
    ipcMain.handle(CHANNELS.getPreferences, (/** @type {IpcInvokeEvent} */ event) => {
      if (!isPreferenceSender(/** @type {IpcInvokeEvent} */ event) && !isCompanionUiSender(event)) {
        return null;
      }
      return ctx.preferencesView();
    });

    // Desktop companion orb / quick bar IPC: strictly gated to trusted
    // `--neha-companion` `neha://ui` windows.
    ipcMain.handle(CHANNELS.companionState, (/** @type {IpcInvokeEvent} */ event) => {
      if (!isCompanionUiSender(event)) return null;
      return ctx.companionStateView?.() ?? null;
    });

    ipcMain.handle(
      CHANNELS.companionAction,
      (/** @type {IpcInvokeEvent} */ event, /** @type {unknown} */ action) => {
        const role = companionSenderRole(event);
        if (role === null || !isCompanionActionAllowed(role, action)) return { ok: false };
        return ctx.handleCompanionAction?.(action) ?? { ok: false };
      },
    );

    // Space-to-shell companion snapshot + Settings preferences bridge.
    ipcMain.handle(
      CHANNELS.companionSnapshot,
      (/** @type {IpcInvokeEvent} */ event, /** @type {unknown} */ snapshot) => {
        if (!isSpaceMainFrameSender(event)) return { ok: false };
        const key = ctx.keyOf(event.sender);
        if (key === null) return { ok: false };
        ctx.updateCompanionSnapshot?.(key, snapshot);
        return { ok: true };
      },
    );

    ipcMain.handle(CHANNELS.companionSettings, (/** @type {IpcInvokeEvent} */ event) => {
      if (!isPreferenceSender(event)) return null;
      return ctx.companionSettingsView?.() ?? null;
    });

    ipcMain.handle(
      CHANNELS.companionSettingsSet,
      (/** @type {IpcInvokeEvent} */ event, /** @type {unknown} */ patch) => {
        if (!isPreferenceSender(event)) return { ok: false };
        try {
          return ctx.setCompanionSettings?.(patch) ?? { ok: false };
        } catch (error) {
          ctx.log("desktop companion settings could not be saved:", messageOf(error));
          return { ok: false };
        }
      },
    );

    ipcMain.handle(
      CHANNELS.setLocale,
      (
        /** @type {IpcInvokeEvent} */ event,
        /** @type {unknown} */ locale,
        /** @type {unknown} */ options,
      ) => {
        if (!isPreferenceSender(/** @type {IpcInvokeEvent} */ event)) return { ok: false };
        try {
          return ctx.setLocale(locale, options);
        } catch (error) {
          ctx.log("the interface language could not be saved:", messageOf(error));
          return { ok: false };
        }
      },
    );

    ipcMain.handle(
      CHANNELS.setTimeZone,
      (/** @type {IpcInvokeEvent} */ event, /** @type {unknown} */ timeZone) => {
        if (!isPreferenceSender(/** @type {IpcInvokeEvent} */ event)) return { ok: false };
        try {
          return ctx.setTimeZone(timeZone);
        } catch (error) {
          ctx.log("the time zone could not be saved:", messageOf(error));
          return { ok: false };
        }
      },
    );

    ipcMain.handle(
      CHANNELS.setTheme,
      (/** @type {IpcInvokeEvent} */ event, /** @type {unknown} */ theme) => {
        if (!isPreferenceSender(/** @type {IpcInvokeEvent} */ event)) return { ok: false };
        try {
          return ctx.setTheme(theme);
        } catch (error) {
          ctx.log("the interface theme could not be saved:", messageOf(error));
          return { ok: false };
        }
      },
    );

    // A Space page's own narrow methods.
    ipcMain.handle(
      CHANNELS.spaceOpenPicker,
      (
        /** @type {IpcInvokeEvent} */ event,
        /** @type {{ x: number, y: number, height?: number } | null | undefined} */ rect,
        /** @type {unknown} */ locale,
      ) => {
        const key = ctx.keyOf(event.sender);
        if (key === null) return;
        if (ctx.pickerOpen) {
          ctx.closePicker();
          return;
        }
        const anchor =
          rect && Number.isFinite(rect.x) && Number.isFinite(rect.y)
            ? {
                x: Math.round(rect.x),
                y: Math.round(rect.y),
                height:
                  typeof rect.height === "number" && Number.isFinite(rect.height)
                    ? Math.round(rect.height)
                    : 0,
              }
            : null;
        const safeLocale = validLocale(locale);
        void ctx.openPicker(anchor, safeLocale);
      },
    );

    ipcMain.handle(CHANNELS.spaceLabel, (/** @type {IpcInvokeEvent} */ event) => {
      const key = ctx.keyOf(event.sender);
      if (key === null) return "";
      return ctx.labelFor(key);
    });

    // The Local Space page asks the shell to open Remote Access settings. Only
    // the Local Space's main frame may navigate the launcher; a Hosted Space or
    // a subframe of the Local Space is refused.
    ipcMain.handle(CHANNELS.spaceOpenRemoteAccess, (/** @type {IpcInvokeEvent} */ event) => {
      if (!isSpaceMainFrameSender(/** @type {IpcInvokeEvent} */ event)) return { ok: false };
      if (ctx.keyOf(event.sender) !== selection.LOCAL_KEY) return { ok: false };
      if (ctx.activeKey !== selection.LOCAL_KEY || ctx.rootActive) return { ok: false };
      if (!ctx.mainWindow || ctx.mainWindow.isDestroyed() || !ctx.mainWindow.isVisible()) {
        return { ok: false };
      }
      if (!senderFrameBelongsToSpace(/** @type {IpcInvokeEvent} */ event, selection.LOCAL_KEY))
        return { ok: false };
      ctx.showRemoteAccessSettings();
      return { ok: true };
    });

    // A Space page asks for a native notification about its own Space. The
    // payload carries a name and what happened, never work content; the page
    // already applied the User's mutes.
    ipcMain.handle(
      CHANNELS.spaceNotify,
      (/** @type {IpcInvokeEvent} */ event, /** @type {unknown} */ payload) => {
        const key = ctx.keyOf(event.sender);
        if (key === null) return;
        const multiSpace = (ctx.spaceEntries?.()?.spaces?.length ?? ctx.spaces.size) > 1;
        const spaceLabel =
          multiSpace && (ctx.rootActive || key !== ctx.activeKey) ? ctx.labelFor(key) : "";
        showSpaceNotification(key, payload, spaceLabel ? { spaceLabel } : undefined);
      },
    );

    // One-click pairing never takes a URL: the Space is the sender's own view.
    // The native dialog inside `connectLocalComputer` is the consent gate, so no
    // renderer can pair this machine without one. Only the one-use code crosses
    // back; the token and polling secret stay in the main process.
    ipcMain.handle(CHANNELS.localComputerConnect, async (/** @type {IpcInvokeEvent} */ event) => {
      const key = ctx.keyOf(event.sender);
      if (key === null) return { ok: false, message: "this page is not a Space" };
      return ctx.connectLocalComputer(key);
    });

    // Retries this machine's Local Computer for the sender Space. For a Hosted
    // Space, this restarts the existing paired daemon without minting a new
    // Computer record; for the Local Space, it buys a ticket with the session
    // cookie so retry needs no pairing code or command line.
    ipcMain.handle(CHANNELS.localComputerRetry, async (/** @type {IpcInvokeEvent} */ event) => {
      const key = ctx.keyOf(event.sender);
      if (key === null) {
        return { ok: false, message: "This page is not a Space." };
      }
      if (key !== selection.LOCAL_KEY) {
        return ctx.retryRemoteComputer(key);
      }
      const origin = ctx.localOrigin;
      if (typeof origin !== "string" || origin === "") {
        return { ok: false, message: "The Local Space is not running on this computer." };
      }
      let cookieName;
      let cookies;
      try {
        cookieName = ctx.sessionCookieName(origin);
        cookies = await session.defaultSession.cookies.get({ url: origin });
      } catch (error) {
        ctx.log("the Local Space session could not be read:", messageOf(error));
        return { ok: false, message: "This computer could not read the Local Space session." };
      }
      const cookie = cookies.find(
        (/** @type {{ name?: string, value?: string }} */ item) =>
          item.name === cookieName && item.value,
      );
      if (!cookie) return { ok: false, message: "Sign in to the Local Space first." };
      // The lookups above cross an await: the view can leave the Local Space and
      // the shell can follow a new origin while the request is in flight.
      if (ctx.keyOf(event.sender) !== selection.LOCAL_KEY || ctx.localOrigin !== origin) {
        return { ok: false, message: "This page is no longer the Local Space." };
      }
      return ctx.retryLocalComputer(origin, cookie);
    });

    // The Local Space page asks whether this machine's own Computer is paired AND
    // online: a pairing record on disk is not connectivity. Only that page may
    // ask, and the answer never carries the token or the Computer id.
    ipcMain.handle(CHANNELS.localComputerStatus, (/** @type {IpcInvokeEvent} */ event) => {
      if (ctx.keyOf(event.sender) !== selection.LOCAL_KEY) return null;
      return ctx.localComputerStatusForPage();
    });

    // Only a saved Space view may learn which paired Computer is this machine,
    // and only when the pairing names that same Space. The id lets its page avoid
    // mirroring the screen back to itself; the credential stays in the main process.
    ipcMain.handle(
      CHANNELS.localComputerId,
      (/** @type {IpcInvokeEvent} */ event, /** @type {unknown} */ candidateId) => {
        const key = ctx.keyOf(event.sender);
        if (key === null) return null;
        const spaceUrl = ctx.spaceOriginFor(key);
        if (spaceUrl === null) return null;
        for (const file of [ctx.computerConfigFile(), ctx.cliComputerConfigFile()]) {
          const id = file && localComputerId(ctx.binaryPath(), file, spaceUrl);
          if (id && (candidateId === undefined || candidateId === id)) return id;
        }
        return null;
      },
    );

    // A Space page's native folder picker. Only the Local Space and a Space
    // paired to this machine open the dialog; every other page gets `null`
    // without one appearing. The page never names a starting folder.
    let folderPickerOpen = false;
    ipcMain.handle(CHANNELS.pickLocalFolder, async (/** @type {IpcInvokeEvent} */ event) => {
      const key = ctx.keyOf(event.sender);
      if (key === null || !mayOpenFolderPickerNow(/** @type {IpcInvokeEvent} */ event, key))
        return null;
      // One native dialog at a time: a second request while the first is open
      // answers null instead of stacking dialogs over the same window.
      if (folderPickerOpen) return null;
      folderPickerOpen = true;
      try {
        /** @type {import("electron").OpenDialogOptions} */
        const options = { properties: ["openDirectory"] };
        const result = ctx.mainWindow
          ? await dialog.showOpenDialog(ctx.mainWindow, options)
          : await dialog.showOpenDialog(options);
        if (result.canceled) return null;
        // The window may switch Spaces, the page may navigate to another origin,
        // and the Native dialog itself takes time: return a path only when the
        // same sender still holds its authorization.
        if (!mayOpenFolderPickerNow(/** @type {IpcInvokeEvent} */ event, key)) return null;
        return result.filePaths?.[0] ?? null;
      } catch (error) {
        ctx.log("the folder picker could not open:", messageOf(error));
        return null;
      } finally {
        folderPickerOpen = false;
      }
    });

    // A Space page's limited access to this computer's folders and its own
    // Files. The page never names a local path: `openLocalWorkspace` reads the
    // Space's saved Workspace and only accepts one bot-directory segment;
    // `verifyDroppedFolder` checks a path the preload resolved from a dropped
    // File; File open and Save As reach only this page's own origin.
    ipcMain.handle(
      CHANNELS.openLocalWorkspace,
      async (/** @type {IpcInvokeEvent} */ event, /** @type {unknown} */ botFolder) => {
        const key = ctx.keyOf(event.sender);
        if (key === null || !mayOpenFolderPickerNow(/** @type {IpcInvokeEvent} */ event, key)) {
          return { ok: false, error: "This page cannot open folders on this computer." };
        }
        const workspace = authoritativeWorkspace(key);
        if (workspace === null || !path.isAbsolute(workspace)) {
          return { ok: false, error: "This Space has no working directory on this computer." };
        }
        let target = workspace;
        if (botFolder !== undefined && botFolder !== null) {
          if (!isSafeBotFolderName(botFolder)) {
            return { ok: false, error: "That folder name is not allowed." };
          }
          target = path.join(workspace, botFolder);
        }
        // Check the drive or mount point before creating anything: an unplugged
        // drive must not leave an empty directory on the system disk.
        const missing = workspaceMountProblem(workspace);
        if (missing !== null) return { ok: false, error: missing };
        let realWorkspace;
        let realTarget;
        try {
          fs.mkdirSync(target, { recursive: true });
          realWorkspace = fs.realpathSync(workspace);
          realTarget = fs.realpathSync(target);
        } catch (error) {
          ctx.log("the working directory could not be opened:", messageOf(error));
          return { ok: false, error: "That folder could not be opened." };
        }
        // A link inside the Workspace that points elsewhere would open a folder
        // the pairing never gave this Space. Resolve both and compare.
        if (!isPathInside(realWorkspace, realTarget)) {
          return { ok: false, error: "That folder is outside the working directory." };
        }
        let stats;
        try {
          stats = fs.statSync(realTarget);
        } catch (error) {
          ctx.log("the working directory could not be read:", messageOf(error));
          return { ok: false, error: "That folder could not be opened." };
        }
        if (!stats.isDirectory()) {
          return { ok: false, error: "That folder could not be opened." };
        }
        let openError;
        try {
          openError = await shell.openPath(realTarget);
        } catch (error) {
          ctx.log("the working directory could not be shown:", messageOf(error));
          return { ok: false, error: "That folder could not be opened." };
        }
        if (typeof openError === "string" && openError !== "") {
          ctx.log("the working directory could not be shown:", openError);
          return { ok: false, error: "That folder could not be opened." };
        }
        return { ok: true };
      },
    );

    // The preload resolves a dropped File's path with `webUtils` and sends it
    // here for verification. The answer is the path only when it is a directory
    // this Space's page may see; every refusal is null.
    ipcMain.handle(
      CHANNELS.verifyDroppedFolder,
      (/** @type {IpcInvokeEvent} */ event, /** @type {unknown} */ candidate) => {
        const key = ctx.keyOf(event.sender);
        if (key === null || !mayOpenFolderPickerNow(/** @type {IpcInvokeEvent} */ event, key))
          return null;
        if (typeof candidate !== "string" || candidate === "") return null;
        if (!path.isAbsolute(candidate) || CONTROL_CHARACTERS.test(candidate)) return null;
        try {
          return fs.statSync(candidate).isDirectory() ? candidate : null;
        } catch {
          return null;
        }
      },
    );

    // Same trust boundary as `verifyDroppedFolder`, for referencing a regular
    // local file by path (oversized files or explicit Shift-drop on Local Computers).
    ipcMain.handle(
      CHANNELS.verifyDroppedFile,
      (/** @type {IpcInvokeEvent} */ event, /** @type {unknown} */ candidate) => {
        const key = ctx.keyOf(event.sender);
        if (key === null || !mayOpenFolderPickerNow(/** @type {IpcInvokeEvent} */ event, key))
          return null;
        if (typeof candidate !== "string" || candidate === "") return null;
        if (!path.isAbsolute(candidate) || CONTROL_CHARACTERS.test(candidate)) return null;
        try {
          return fs.statSync(candidate).isFile() ? candidate : null;
        } catch {
          return null;
        }
      },
    );

    // A File the Space's own session may read: `fileId` is a canonical entity id
    // and `fileName` is only a display name. Only whitelisted document/media
    // names are handed to the system; everything else is revealed in the file
    // manager. One open runs at a time.
    let openFileOpen = false;
    ipcMain.handle(
      CHANNELS.openSpaceFile,
      async (
        /** @type {IpcInvokeEvent} */ event,
        /** @type {unknown} */ fileId,
        /** @type {unknown} */ fileName,
      ) => {
        const key = ctx.keyOf(event.sender);
        if (key === null || !mayUseSpaceFilesNow(/** @type {IpcInvokeEvent} */ event, key)) {
          return { ok: false, error: "This page cannot open files from this Space." };
        }
        if (!isValidFileId(fileId)) {
          return { ok: false, error: "That file is not available." };
        }
        if (openFileOpen) {
          return { ok: false, error: "Another file is already opening." };
        }
        openFileOpen = true;
        try {
          const displayName = typeof fileName === "string" ? fileName : "";
          const safeName = safeFileName(displayName);
          const openable = isOpenableFileName(displayName) && isOpenableFileName(safeName);
          let downloaded;
          try {
            downloaded = await downloadSpaceFile(/** @type {IpcInvokeEvent} */ event, key, fileId);
          } catch (error) {
            ctx.log("a Space File could not be downloaded:", messageOf(error));
            return { ok: false, error: "That file could not be downloaded." };
          }
          let localPath;
          let attemptDirectory;
          try {
            const root = openedFilesRoot();
            ensurePrivateDirectory(root);
            const fileDirectory = path.join(root, fileId);
            ensurePrivateDirectory(fileDirectory);
            // Each open gets its own attempt directory. Earlier copies may still
            // be open in another app (Windows refuses to replace them) and stay
            // untouched; only this attempt is removed on failure.
            attemptDirectory = path.join(fileDirectory, randomBytes(8).toString("hex"));
            ensurePrivateDirectory(attemptDirectory);
            localPath = path.join(attemptDirectory, safeName);
            const temporary = path.join(
              attemptDirectory,
              `.neha-${randomBytes(8).toString("hex")}.tmp`,
            );
            await writeDownload(downloaded.response, temporary, downloaded.signal);
            // The download can take a while: the page may have switched Space or
            // navigated, and its frame may be gone. Re-check before the file
            // becomes visible; a refusal removes only this attempt's directory.
            if (
              ctx.keyOf(event.sender) !== key ||
              !mayUseSpaceFilesNow(/** @type {IpcInvokeEvent} */ event, key)
            ) {
              try {
                fs.rmSync(attemptDirectory, { recursive: true, force: true });
              } catch {}
              return { ok: false, error: "This page cannot open files from this Space." };
            }
            fs.renameSync(temporary, localPath);
          } catch (error) {
            try {
              if (attemptDirectory) fs.rmSync(attemptDirectory, { recursive: true, force: true });
            } catch {}
            ctx.log("a Space File could not be saved for opening:", messageOf(error));
            return { ok: false, error: "That file could not be opened." };
          }
          // Re-check before opening or revealing: the page can lose its Space
          // while the download is written.
          if (
            ctx.keyOf(event.sender) !== key ||
            !mayUseSpaceFilesNow(/** @type {IpcInvokeEvent} */ event, key)
          ) {
            try {
              fs.rmSync(attemptDirectory, { recursive: true, force: true });
            } catch {}
            return { ok: false, error: "This page cannot open files from this Space." };
          }
          if (!openable) {
            try {
              shell.showItemInFolder(localPath);
            } catch (error) {
              ctx.log("a Space File could not be revealed:", messageOf(error));
              return { ok: false, error: "That file could not be opened." };
            }
            return { ok: true, revealed: true };
          }
          let openError;
          try {
            openError = await shell.openPath(localPath);
          } catch (error) {
            ctx.log("a Space File could not be opened:", messageOf(error));
            return { ok: false, error: "That file could not be opened." };
          }
          if (typeof openError === "string" && openError !== "") {
            ctx.log("a Space File could not be opened:", openError);
            return { ok: false, error: "That file could not be opened." };
          }
          return { ok: true };
        } finally {
          openFileOpen = false;
        }
      },
    );

    // The same File written where the User chooses. One save dialog at a time;
    // authorization and the id are checked again after the dialog, and the
    // download lands in a sibling `.tmp` file that is renamed only when whole.
    let saveDialogOpen = false;
    ipcMain.handle(
      CHANNELS.saveSpaceFileAs,
      async (
        /** @type {IpcInvokeEvent} */ event,
        /** @type {unknown} */ fileId,
        /** @type {unknown} */ fileName,
      ) => {
        const key = ctx.keyOf(event.sender);
        if (key === null || !mayUseSpaceFilesNow(/** @type {IpcInvokeEvent} */ event, key)) {
          return { ok: false, error: "This page cannot save files from this Space." };
        }
        if (!isValidFileId(fileId)) {
          return { ok: false, error: "That file is not available." };
        }
        if (saveDialogOpen) {
          return { ok: false, error: "Another save is already in progress." };
        }
        saveDialogOpen = true;
        try {
          const options = { defaultPath: safeFileName(fileName) };
          const result = ctx.mainWindow
            ? await dialog.showSaveDialog(ctx.mainWindow, options)
            : await dialog.showSaveDialog(options);
          if (
            !result ||
            result.canceled ||
            typeof result.filePath !== "string" ||
            result.filePath === ""
          ) {
            return { ok: true, canceled: true };
          }
          // The dialog is a long await: the page may have switched Space or
          // navigated while it was open. Check the same sender again before a
          // byte crosses.
          if (
            !mayUseSpaceFilesNow(/** @type {IpcInvokeEvent} */ event, key) ||
            !isValidFileId(fileId)
          ) {
            return { ok: false, error: "This page can no longer save that file." };
          }
          const target = result.filePath;
          const temporary = path.join(
            path.dirname(target),
            `.neha-${randomBytes(8).toString("hex")}.tmp`,
          );
          try {
            const downloaded = await downloadSpaceFile(
              /** @type {IpcInvokeEvent} */ event,
              key,
              fileId,
            );
            await writeDownload(downloaded.response, temporary, downloaded.signal);
            // The download can take a while: re-check the same sender again before
            // the finished file replaces the chosen target.
            if (
              ctx.keyOf(event.sender) !== key ||
              !mayUseSpaceFilesNow(/** @type {IpcInvokeEvent} */ event, key)
            ) {
              try {
                fs.rmSync(temporary, { force: true });
              } catch {}
              return { ok: false, error: "This page can no longer save that file." };
            }
            fs.renameSync(temporary, target);
          } catch (error) {
            try {
              fs.rmSync(temporary, { force: true });
            } catch {}
            ctx.log("a Space File could not be saved:", messageOf(error));
            return { ok: false, error: "That file could not be saved." };
          }
          return { ok: true };
        } catch (error) {
          ctx.log("the Save As dialog could not open:", messageOf(error));
          return { ok: false, error: "That file could not be saved." };
        } finally {
          saveDialogOpen = false;
        }
      },
    );

    // Exports this Space as a verified archive written where the User chooses.
    // One dialog and download at a time; the archive lands in a sibling `.tmp`
    // file and is renamed only when complete, so a failed or cancelled export
    // leaves no half-written file behind.
    let exportDialogOpen = false;
    ipcMain.handle(
      CHANNELS.saveSpaceExportAs,
      async (/** @type {IpcInvokeEvent} */ event, /** @type {unknown} */ fileName) => {
        const key = ctx.keyOf(event.sender);
        if (key === null || !mayUseSpaceFilesNow(/** @type {IpcInvokeEvent} */ event, key)) {
          return { ok: false, error: "This page cannot export data from this Space." };
        }
        if (exportDialogOpen) {
          return { ok: false, error: "Another export is already in progress." };
        }
        exportDialogOpen = true;
        try {
          const options = {
            defaultPath: spaceExportFileName(fileName),
            filters: [{ name: "Neha Space export", extensions: ["tar.gz"] }],
          };
          const result = ctx.mainWindow
            ? await dialog.showSaveDialog(ctx.mainWindow, options)
            : await dialog.showSaveDialog(options);
          if (
            !result ||
            result.canceled ||
            typeof result.filePath !== "string" ||
            result.filePath === ""
          ) {
            return { ok: true, canceled: true };
          }
          // The dialog is a long await: the page may have switched Space or
          // navigated while it was open. Check the same sender again before a
          // byte crosses.
          if (!mayUseSpaceFilesNow(/** @type {IpcInvokeEvent} */ event, key)) {
            return { ok: false, error: "This page can no longer export this Space." };
          }
          const target = result.filePath;
          const temporary = path.join(
            path.dirname(target),
            `.neha-${randomBytes(8).toString("hex")}.tmp`,
          );
          try {
            const downloaded = await downloadSpaceExport(/** @type {IpcInvokeEvent} */ event, key);
            await writeDownload(
              downloaded.response,
              temporary,
              downloaded.signal,
              MAX_SPACE_EXPORT_BYTES,
            );
            // The download can take a while: re-check the same sender again
            // before the finished archive replaces the chosen target.
            if (
              ctx.keyOf(event.sender) !== key ||
              !mayUseSpaceFilesNow(/** @type {IpcInvokeEvent} */ event, key)
            ) {
              try {
                fs.rmSync(temporary, { force: true });
              } catch {}
              return { ok: false, error: "This page can no longer export this Space." };
            }
            fs.renameSync(temporary, target);
          } catch (error) {
            try {
              fs.rmSync(temporary, { force: true });
            } catch {}
            ctx.log("the Space data could not be exported:", messageOf(error));
            return { ok: false, error: "The Space data could not be exported." };
          }
          return { ok: true, path: target };
        } catch (error) {
          ctx.log("the export save dialog could not open:", messageOf(error));
          return { ok: false, error: "The Space data could not be exported." };
        } finally {
          exportDialogOpen = false;
        }
      },
    );

    // Exports one Chat or readable Group as Markdown through a native save
    // dialog. Writes to a sibling `.tmp` file and renames only on completion.
    let chatExportDialogOpen = false;
    ipcMain.handle(
      CHANNELS.saveChatExportAs,
      async (
        /** @type {IpcInvokeEvent} */ event,
        /** @type {unknown} */ chatId,
        /** @type {unknown} */ fileName,
      ) => {
        const key = ctx.keyOf(event.sender);
        if (key === null || !mayUseSpaceFilesNow(/** @type {IpcInvokeEvent} */ event, key)) {
          return { ok: false, error: "This page cannot export conversations from this Space." };
        }
        if (!isValidFileId(chatId)) {
          return { ok: false, error: "That conversation is not available." };
        }
        if (chatExportDialogOpen) {
          return { ok: false, error: "Another conversation export is already in progress." };
        }
        chatExportDialogOpen = true;
        try {
          const options = {
            defaultPath: chatExportFileName(fileName),
            filters: [{ name: "Markdown", extensions: ["md"] }],
          };
          const result = ctx.mainWindow
            ? await dialog.showSaveDialog(ctx.mainWindow, options)
            : await dialog.showSaveDialog(options);
          if (
            !result ||
            result.canceled ||
            typeof result.filePath !== "string" ||
            result.filePath === ""
          ) {
            return { ok: true, canceled: true };
          }
          if (!mayUseSpaceFilesNow(/** @type {IpcInvokeEvent} */ event, key)) {
            return { ok: false, error: "This page can no longer export from this Space." };
          }
          const target = result.filePath;
          const temporary = path.join(
            path.dirname(target),
            `.neha-${randomBytes(8).toString("hex")}.tmp`,
          );
          try {
            const downloaded = await downloadChatExport(
              /** @type {IpcInvokeEvent} */ event,
              key,
              chatId,
            );
            await writeDownload(
              downloaded.response,
              temporary,
              downloaded.signal,
              MAX_DOWNLOAD_BYTES,
            );
            if (
              ctx.keyOf(event.sender) !== key ||
              !mayUseSpaceFilesNow(/** @type {IpcInvokeEvent} */ event, key)
            ) {
              try {
                fs.rmSync(temporary, { force: true });
              } catch {}
              return { ok: false, error: "This page can no longer export from this Space." };
            }
            fs.renameSync(temporary, target);
          } catch (error) {
            try {
              fs.rmSync(temporary, { force: true });
            } catch {}
            ctx.log("the conversation could not be exported:", messageOf(error));
            return { ok: false, error: "That conversation could not be exported." };
          }
          return { ok: true, path: target };
        } catch (error) {
          ctx.log("the conversation export save dialog could not open:", messageOf(error));
          return { ok: false, error: "That conversation could not be exported." };
        } finally {
          chatExportDialogOpen = false;
        }
      },
    );

    // The shell update never crosses into a Space or deployment-root page.
    ipcMain.handle(CHANNELS.updaterState, (/** @type {IpcInvokeEvent} */ event) => {
      if (!ctx.isUpdaterSender(/** @type {IpcInvokeEvent} */ event)) return null;
      return ctx.desktopUpdater?.getState() ?? null;
    });

    ipcMain.handle(CHANNELS.updaterCheck, async (/** @type {IpcInvokeEvent} */ event) => {
      if (!ctx.isUpdaterSender(/** @type {IpcInvokeEvent} */ event) || !ctx.desktopUpdater)
        return { ok: false };
      return ctx.desktopUpdater.check({ manual: true });
    });

    ipcMain.handle(CHANNELS.updaterDownload, async (/** @type {IpcInvokeEvent} */ event) => {
      if (!ctx.isUpdaterSender(/** @type {IpcInvokeEvent} */ event) || !ctx.desktopUpdater)
        return { ok: false };
      return ctx.desktopUpdater.download();
    });

    ipcMain.handle(
      CHANNELS.updaterSetReceiveBeta,
      (/** @type {IpcInvokeEvent} */ event, /** @type {unknown} */ enabled) => {
        if (!ctx.isUpdaterSender(/** @type {IpcInvokeEvent} */ event) || !ctx.desktopUpdater)
          return { ok: false };
        return ctx.desktopUpdater.setReceiveBeta(enabled === true);
      },
    );

    ipcMain.handle(
      CHANNELS.updaterInstall,
      async (
        /** @type {IpcInvokeEvent} */ event,
        /** @type {{ confirmed?: unknown } | null | undefined} */ options,
      ) => {
        if (!ctx.isUpdaterSender(/** @type {IpcInvokeEvent} */ event) || !ctx.desktopUpdater)
          return { ok: false };
        return ctx.desktopUpdater.install({ confirmed: options?.confirmed === true });
      },
    );

    ipcMain.handle(CHANNELS.updaterDismiss, (/** @type {IpcInvokeEvent} */ event) => {
      if (!ctx.isUpdaterSender(/** @type {IpcInvokeEvent} */ event) || !ctx.desktopUpdater)
        return { ok: false };
      return ctx.desktopUpdater.dismiss();
    });

    ipcMain.handle(CHANNELS.updaterReleaseNotes, async (/** @type {IpcInvokeEvent} */ event) => {
      if (!ctx.isUpdaterSender(/** @type {IpcInvokeEvent} */ event) || !ctx.desktopUpdater)
        return { ok: false };
      try {
        return await ctx.desktopUpdater.openReleaseNotes();
      } catch (error) {
        return { ok: false, message: messageOf(error) };
      }
    });
  }

  // ------------------------------------------------------------------ lifecycle ---

  /** What the updater must stop and what its consent dialog may warn about. */

  return {
    clearOpenedFiles,
    isTrustedPage,
    isTrustedUiSender,
    isUpdaterSender,
    keyOf,
    openedFilesRoot,
    pickerRoot,
    registerIpc,
    rootForSender,
    showSpaceNotification,
    workspaceMountProblem,
  };
}

module.exports = createIpc;
Object.assign(module.exports, {
  escapeReservedFileName,
  fitSafeFileName,
  isSafeBotFolderName,
  safeFileName,
  isValidFileId,
  isOpenableFileName,
  isPathInside,
  mountRootFor,
  mountProblem,
  SAFE_OPEN_EXTENSIONS,
});
