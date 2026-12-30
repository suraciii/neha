// Pure local-folder, File-name, and mount safety rules shared by the shell's
// IPC domains. These rules are exported for tests.

const nodePath = require("node:path");
const nodeFs = require("node:fs");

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

module.exports = {
  CONTROL_CHARACTERS,
  DOWNLOAD_TIMEOUT_MS,
  MAX_DOWNLOAD_BYTES,
  MAX_SPACE_EXPORT_BYTES,
  SAFE_OPEN_EXTENSIONS,
  SPACE_EXPORT_DEFAULT_NAME,
  SPACE_EXPORT_TIMEOUT_MS,
  escapeReservedFileName,
  fitSafeFileName,
  isOpenableFileName,
  isPathInside,
  isSafeBotFolderName,
  isValidFileId,
  mountProblem,
  mountRootFor,
  safeFileName,
};
