// The shell's IPC surface.
//
// Every channel is authorized here against the view it came from: trusted
// launcher and Spaces pages, a Space's own narrow bridge, or a deployment root
// that gets nothing. A handler only reads its arguments and calls ctx.

const { CHANNELS } = require("./ipc-channels");
const { validLocale } = require("./i18n");
const {
  MAX_LIVE_NOTIFICATIONS,
  allowNotification,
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
const CONTROL_CHARACTERS = /[\u0000-\u001f\u007f-\u009f]/;
const WINDOWS_RESERVED_NAMES = new Set([
  "con", "prn", "aux", "nul",
  "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8", "com9",
  "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
]);
/** Extensions that must never be handed to the system to open. */
const BLOCKED_OPEN_EXTENSIONS = new Set([
  ".exe", ".msi", ".bat", ".cmd", ".com", ".scr", ".ps1", ".vbs", ".js", ".jse",
  ".wsf", ".hta", ".app", ".dmg", ".pkg", ".command", ".sh", ".zsh", ".bash",
  ".run", ".appimage", ".desktop", ".jar", ".lnk",
]);

/** Lowercase only ASCII letters, matching Rust's `eq_ignore_ascii_case`. */
function asciiLower(value) {
  return value.replace(/[A-Z]/g, (letter) => letter.toLowerCase());
}

/**
 * Whether one bot-directory component is safe on every filesystem.
 *
 * Mirrors `neha::folder::is_safe_bot_folder_name`: non-empty, at most 128
 * UTF-8 bytes, no `/`, `\`, NUL, or control characters, not `.` or `..`,
 * does not begin with `.` or end with `.` or a space, is not `shared`, and
 * does not name a Windows reserved device before its first `.`.
 */
function isSafeBotFolderName(name) {
  if (typeof name !== "string" || name === "") return false;
  if (name === "." || name === "..") return false;
  if (name.startsWith(".") || name.endsWith(".") || name.endsWith(" ")) return false;
  if (/[/\\]/.test(name) || CONTROL_CHARACTERS.test(name)) return false;
  if (Buffer.byteLength(name, "utf8") > MAX_BOT_FOLDER_BYTES) return false;
  if (asciiLower(name) === "shared") return false;
  const stem = asciiLower(name.split(".")[0]);
  return !WINDOWS_RESERVED_NAMES.has(stem);
}

/**
 * One safe, single-segment file name for a downloaded File.
 *
 * Control characters are dropped; path separators and Windows-illegal
 * characters (`<>:"|?*`) become `_`; trailing dots and spaces are removed.
 * A leading dot is kept, so an extension-only name like `.exe` still ends in
 * its extension and stays blocked from being opened. An empty result or
 * `.`/`..` falls back to `file`, and a Windows reserved device name gets a
 * leading `_` instead of naming a device. The result is always one segment.
 */
function safeFileName(value) {
  const raw = typeof value === "string" ? value : "";
  let name = raw
    .replace(CONTROL_CHARACTERS, "")
    .replace(/[\\/]/g, "_")
    .replace(/[<>:"|?*]/g, "_")
    .trim()
    .replace(/[. ]+$/, "");
  if (name === "" || name === "." || name === "..") return "file";
  if (WINDOWS_RESERVED_NAMES.has(asciiLower(name.split(".")[0]))) name = `_${name}`;
  return name;
}

/** Whether a renderer-supplied id is a canonical entity id (UUIDv7). */
function isValidFileId(fileId) {
  return (
    typeof fileId === "string" &&
    /^[0-9a-f]{8}-[0-9a-f]{4}-7[0-9a-f]{3}-[0-9a-f]{4}-[0-9a-f]{12}$/.test(fileId)
  );
}

/**
 * Whether opening this downloaded file would execute it.
 *
 * Matches the suffix rather than only `path.extname`, so an extension-only
 * `.exe` or `.sh` is caught like any other executable.
 */
function isBlockedExecutable(fileName) {
  const name = asciiLower(typeof fileName === "string" ? fileName : "");
  return [...BLOCKED_OPEN_EXTENSIONS].some((extension) => name.endsWith(extension));
}

/**
 * The drive or mount point a Workspace path depends on, or null when the
 * path lives on an ordinary internal directory whose parents can be recreated.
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

/** Decodes the octal escapes (`\040`, `\011`, `\012`, `\134`) mountinfo uses. */
function decodeMountInfoField(value) {
  return value.replace(/\\([0-7]{3})/g, (_match, octal) =>
    String.fromCharCode(Number.parseInt(octal, 8)),
  );
}

/** Whether the kernel's mount table lists `root` as a mount point (field 5). */
function mountInfoLists(text, root) {
  for (const line of String(text ?? "").split("\n")) {
    if (line === "") continue;
    const fields = line.split(" ");
    // mountinfo: id parent major:minor root mount_point options ...
    if (fields.length < 5) continue;
    if (decodeMountInfoField(fields[4]) === root) return true;
  }
  return false;
}

/** Linux's mount table, or "" when this host has none (for example macOS). */
function readLinuxMountInfo() {
  try {
    return nodeFs.readFileSync("/proc/self/mountinfo", "utf8");
  } catch {
    return "";
  }
}

/**
 * The message for a missing drive or unmounted volume, or null when reachable.
 *
 * An unplugged drive must not get an empty directory created on the system
 * disk, so this runs before any `mkdir`. A plain directory that happens to sit
 * at a mount point path is not a mount: on macOS the anchor must be on another
 * device than `/Volumes`; on Linux the anchor appears in the kernel's mount
 * table or is on another device than its parent. `statDirectory` and
 * `readMountInfo` are injectable so the rules can be tested on any host.
 */
function mountProblem(workspace, platform, statDirectory, readMountInfo = readLinuxMountInfo) {
  const root = mountRootFor(workspace, platform);
  if (root === null) return null;
  const refusal = platform === "win32"
    ? `The drive ${root} is not connected.`
    : `The disk ${root} is not connected.`;
  let stats;
  try {
    stats = statDirectory(root);
  } catch {
    return refusal;
  }
  if (!stats || typeof stats.isDirectory !== "function" || !stats.isDirectory()) return refusal;
  if (platform === "win32") return null;
  const dev = stats.dev;
  if (platform === "darwin") {
    // `/Volumes/<vol>` is a mounted volume only when it lives on another
    // device than `/Volumes`; a plain directory there is on the system disk.
    let volumes;
    try {
      volumes = statDirectory("/Volumes");
    } catch {
      return refusal;
    }
    if (!volumes || typeof volumes.isDirectory !== "function" || !volumes.isDirectory()) {
      return refusal;
    }
    return dev !== undefined && dev !== null && dev !== volumes.dev ? null : refusal;
  }
  // Linux and other POSIX hosts: the kernel's mount table or a device change
  // from the parent directory proves a real mount. A plain directory on the
  // system disk satisfies neither and is refused before any `mkdir`.
  let parent;
  try {
    parent = statDirectory(nodePath.dirname(root));
  } catch {
    parent = null;
  }
  if (
    parent &&
    dev !== undefined && dev !== null &&
    parent.dev !== undefined && parent.dev !== null &&
    parent.dev !== dev
  ) {
    return null;
  }
  return mountInfoLists(readMountInfo(), root) ? null : refusal;
}

/** Whether `child` is `parent` or sits below it once both are resolved. */
function isPathInside(parent, child) {
  const relative = nodePath.relative(parent, child);
  return relative === "" || (!relative.startsWith("..") && !nodePath.isAbsolute(relative));
}

/**
 * @param {{ ctx: ShellContext, electron: Record<string, any>, lib: Record<string, any> }} deps
 */
function createIpc({ ctx, electron, lib }) {
  const { dialog, ipcMain, protocol, session, shell, Notification } = electron;
  const { URL, fs, localComputerId, os, pairingWorkspace, path, randomBytes, selection } = lib;
  // Notifications the User has not dismissed yet; the operating system may
  // collect an object the main process no longer holds. The set is bounded so
  // a page that notifies repeatedly cannot grow it.
  const liveNotifications = new Set();
  // The last notification each Space asked for; the page supplies the words,
  // so the shell rate limits them.
  const notifiedAt = new Map();
function keyOf(sender) {
  for (const entry of ctx.spaces.values()) {
    if (entry.view.webContents === sender) return entry.key;
  }
  return null;
}

/**
 * Whether this Space is the Local Space or a Space already paired to this
 * machine. A pairing record names the Space's origin, so every call reads the
 * saved pairing instead of trusting a cached flag.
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

/** The deployment root a sender's saved Space owns, never a renderer claim. */
function rootForSender(sender) {
  const key = ctx.keyOf(sender);
  if (key === null) return null;
  const root = selection.savedRootFor(ctx.model, key) ?? ctx.spaces.get(key)?.handoffRoot ?? null;
  return root === null ? null : { key, root };
}

function isTrustedPage(sender) {
  if (ctx.launcherView && ctx.launcherView.webContents === sender) return true;
  if (ctx.pickerView && ctx.pickerView.webContents === sender) return true;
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
 * Whether an event comes from the main frame of one of this shell's Spaces.
 *
 * Fail-closed: the sender must be a Space this shell created, and the event
 * must name that page's own main frame. A missing `senderFrame` or `mainFrame`,
 * a destroyed frame, and a subframe (different routing id) all refuse, so an
 * iframe cannot borrow its page's preferences bridge.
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
 */
function mayOpenFolderPickerNow(event, key) {
  if (!isSpaceMainFrameSender(event)) return false;
  const frame = event.senderFrame;
  if (!frame || (typeof frame.isDestroyed === "function" && frame.isDestroyed())) return false;
  if (ctx.activeKey !== key || ctx.rootActive) return false;
  if (ctx.mainWindow && (ctx.mainWindow.isDestroyed() || !ctx.mainWindow.isVisible())) return false;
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
 */
function mayUseSpaceFilesNow(event, key) {
  if (key === null || ctx.keyOf(event.sender) !== key) return false;
  if (!isSpaceMainFrameSender(event)) return false;
  if (ctx.activeKey !== key || ctx.rootActive) return false;
  return senderFrameBelongsToSpace(event, key);
}

/**
 * The Workspace the pairing table saves for one Space.
 *
 * A Local Space opens its default before the first pairing; every other
 * Space must have a saved pairing, which `mayPickLocalFolder` already
 * required. The renderer never names this path.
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
      ctx.log("the saved Workspace could not be read:", error?.message || String(error));
    }
  }
  return key === selection.LOCAL_KEY ? ctx.localComputerWorkspace() : null;
}

/** The private directory that holds Files opened from Spaces. */
function openedFilesRoot() {
  return path.join(os.tmpdir(), "neha-opened-files");
}

/**
 * Creates `directory` as a private 0700 directory, refusing a link or a
 * directory this user cannot secure: the shared temp root is predictable, so
 * another local account could pre-create it.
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

/** The body of a download as a Node stream, whether web or iterable. */
function bodyStream(body) {
  if (body && typeof body.getReader === "function") return Readable.fromWeb(body);
  if (body && typeof body[Symbol.asyncIterator] === "function") return body;
  throw new Error("the download had no body");
}

/** Streams a download into a new 0600 file. */
async function writeDownload(response, target) {
  await pipeline(
    bodyStream(response.body),
    fs.createWriteStream(target, { flags: "wx", mode: 0o600 }),
  );
}

/**
 * Downloads one File from the Space's own origin with this page's session.
 *
 * The origin comes from the shell's saved Space, never from the renderer;
 * redirects are refused so the session cookie cannot follow a cross-origin
 * answer.
 */
async function downloadSpaceFile(event, key, fileId) {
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
  const response = await fetcher.fetch(`${parsed.origin}/api/files/${fileId}`, {
    redirect: "error",
    headers: { accept: "*/*" },
  });
  if (!response.ok || !response.body) {
    throw new Error(`the Space answered ${response.status}`);
  }
  return response;
}

/** The one check every preference handler applies before reading or writing. */
function isPreferenceSender(event) {
  return isTrustedUiSender(event) || isSpaceMainFrameSender(event);
}

/** Updater IPC is trusted-page-only and still checks the sender frame's scheme. */
function isUpdaterSender(event) {
  return isTrustedUiSender(event);
}

/** The deployment root the picker may open: its current Space first, then a recorded root. */
function pickerRoot() {
  const active = ctx.spaceEntries().spaces.find((space) => space.active);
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

function registerIpc() {
  ipcMain.handle(CHANNELS.hostedRoot, async (event) => {
    return ctx.rootForSender(event.sender)?.root ?? null;
  });

  ipcMain.handle(CHANNELS.openYourSpaces, async (event) => {
    const source = ctx.rootForSender(event.sender);
    if (source === null) return { ok: false, message: "this page has no deployment root" };
    try {
      await ctx.openRoot(source.root, `${source.root}/`, source.key);
      return { ok: true };
    } catch (error) {
      return { ok: false, message: error?.message || String(error) };
    }
  });

  ipcMain.handle(CHANNELS.spacesRoot, (event) => {
    if (!ctx.isTrustedPage(event.sender)) return null;
    return ctx.pickerRoot()?.root ?? null;
  });

  ipcMain.handle(CHANNELS.spacesOpenRoot, async (event) => {
    if (!ctx.isTrustedPage(event.sender)) return { ok: false };
    const target = ctx.pickerRoot();
    if (target === null) return { ok: false, message: "this app has no deployment root" };
    try {
      await ctx.openRoot(target.root, `${target.root}/`, target.key);
      ctx.closePicker();
      return { ok: true };
    } catch (error) {
      return { ok: false, message: error?.message || String(error) };
    }
  });

  ipcMain.handle(CHANNELS.chooseLocal, async (event) => {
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
      await ctx.showLauncher();
      ctx.showLocalStartFailure(error);
      return { ok: false, message: error?.message || String(error) };
    }
  });

  ipcMain.handle(CHANNELS.connectRemote, async (event, url) => {
    if (!ctx.isTrustedPage(event.sender)) return { ok: false };
    const target = String(url);
    try {
      // A Space whose root has no session signs in through the browser: the
      // shell's own view cannot finish a cross-origin provider redirect.
      const began = await ctx.beginRemoteConnect(target);
      if (began.status === "waiting") {
        return { ok: false, waiting: true, host: began.host };
      }
      if (began.status === "failed") {
        return { ok: false, message: "the browser did not open" };
      }
      await ctx.addRemoteSpace(target, began.bootstrap);
      return { ok: true };
    } catch (error) {
      ctx.logLoadError("could not connect to the Space", selection.originKey(target), error);
      return { ok: false, message: error?.message || String(error) };
    }
  });

  // The browser approval a remote sign-in waits on. The launcher learns the
  // outcome so it can explain a refusal; an approval replaces this page.
  ipcMain.handle(CHANNELS.remoteLoginWait, (event) => {
    if (!isTrustedUiSender(event)) return { status: "idle" };
    return ctx.waitRemoteLogin();
  });

  ipcMain.handle(CHANNELS.remoteLoginCancel, (event) => {
    if (!isTrustedUiSender(event)) return { status: "idle" };
    return ctx.cancelRemoteLogin();
  });

  // Remote Access belongs to the trusted launcher. Its probe runs here, in the
  // main process, and its configuration never crosses into a Space page.
  ipcMain.handle(CHANNELS.remoteAccess, (event) => {
    if (!isTrustedUiSender(event)) return null;
    return ctx.remoteAccessView();
  });

  ipcMain.handle(CHANNELS.remoteAccessSet, async (event, config) => {
    if (!isTrustedUiSender(event)) {
      return { ok: false, message: "this page cannot change Remote Access" };
    }
    try {
      return await ctx.setRemoteAccess(config);
    } catch (error) {
      return { ok: false, message: error?.message || "Remote Access could not be saved" };
    }
  });

  ipcMain.handle(CHANNELS.remoteAccessTest, async (event, origin) => {
    if (!isTrustedUiSender(event)) return { ok: false, reason: "invalid" };
    return ctx.testRemoteAccess(origin);
  });

  // A trusted launcher's primary "Show phone pairing QR" action opens the
  // Local Space's pairing dialog through the same path as the native menu.
  ipcMain.handle(CHANNELS.remoteAccessShowPairing, async (event) => {
    if (!isTrustedUiSender(event)) return { ok: false };
    const result = await ctx.connectPhoneFromMenu();
    return result && typeof result.ok === "boolean" ? result : { ok: false };
  });

  // The trusted pages' list. A Space page never reaches these.
  ipcMain.handle(CHANNELS.spacesList, async (event) => {
    if (!ctx.isTrustedPage(event.sender)) return { spaces: [], last: null };
    const answer = ctx.spaceEntries();
    void ctx.syncCatalog().then((changed) => {
      if (changed) ctx.refreshSpaceLists();
    });
    return answer;
  });

  ipcMain.handle(CHANNELS.spacesOpen, async (event, key) => {
    if (!ctx.isTrustedPage(event.sender)) return;
    ctx.closePicker();
    const target = String(key);
    try {
      await ctx.showSpace(target);
    } catch (error) {
      ctx.logLoadError("cannot open that Space", target, error);
      await ctx.showLauncher();
    }
  });

  ipcMain.handle(CHANNELS.spacesAdd, async (event, url) => {
    if (!ctx.isTrustedPage(event.sender)) return { ok: false };
    try {
      await ctx.addRemoteSpace(String(url));
      ctx.closePicker();
      ctx.installMenu();
      return { ok: true };
    } catch (error) {
      return { ok: false, message: error?.message || String(error) };
    }
  });

  ipcMain.handle(CHANNELS.spacesRemove, async (event, key) => {
    if (!ctx.isTrustedPage(event.sender)) return { ok: false };
    const result = await ctx.removeSpace(String(key));
    ctx.installMenu();
    return result;
  });

  ipcMain.handle(CHANNELS.spacesRename, async (event, key, label) => {
    if (!ctx.isTrustedPage(event.sender)) return { ok: false };
    const result = ctx.renameSpace(String(key), String(label ?? ""));
    ctx.installMenu();
    return result;
  });

  ipcMain.handle(CHANNELS.spacesSync, async (event) => {
    if (!ctx.isTrustedPage(event.sender)) return { ok: false };
    const changed = await ctx.syncCatalog(true);
    if (changed) ctx.refreshSpaceLists();
    return { ok: true, changed };
  });

  ipcMain.handle(CHANNELS.spacesClose, (event) => {
    if (!ctx.isTrustedPage(event.sender)) return;
    ctx.closePicker();
  });

  // The language and time zone are this computer's settings, so only the
  // trusted pages and a Space's main frame may read or change them. A disk
  // failure is reported as a refusal instead of an uncaught IPC rejection.
  ipcMain.handle(CHANNELS.getPreferences, (event) => {
    if (!isPreferenceSender(event)) return null;
    return ctx.preferencesView();
  });

  ipcMain.handle(CHANNELS.setLocale, (event, locale, options) => {
    if (!isPreferenceSender(event)) return { ok: false };
    try {
      return ctx.setLocale(locale, options);
    } catch (error) {
      ctx.log("the interface language could not be saved:", error?.message || String(error));
      return { ok: false };
    }
  });

  ipcMain.handle(CHANNELS.setTimeZone, (event, timeZone) => {
    if (!isPreferenceSender(event)) return { ok: false };
    try {
      return ctx.setTimeZone(timeZone);
    } catch (error) {
      ctx.log("the time zone could not be saved:", error?.message || String(error));
      return { ok: false };
    }
  });

  // A Space page's own narrow methods.
  ipcMain.handle(CHANNELS.spaceOpenPicker, (event, rect, locale) => {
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
            height: Number.isFinite(rect.height) ? Math.round(rect.height) : 0,
          }
        : null;
    const safeLocale = validLocale(locale);
    void ctx.openPicker(anchor, safeLocale);
  });

  ipcMain.handle(CHANNELS.spaceLabel, (event) => {
    const key = ctx.keyOf(event.sender);
    if (key === null) return "";
    return ctx.labelFor(key);
  });

  // The Local Space page asks the shell to open Remote Access settings. Only
  // the Local Space's main frame may navigate the launcher; a Hosted Space or
  // a subframe of the Local Space is refused.
  ipcMain.handle(CHANNELS.spaceOpenRemoteAccess, (event) => {
    if (!isSpaceMainFrameSender(event)) return { ok: false };
    if (ctx.keyOf(event.sender) !== selection.LOCAL_KEY) return { ok: false };
    if (ctx.activeKey !== selection.LOCAL_KEY || ctx.rootActive) return { ok: false };
    if (!ctx.mainWindow || ctx.mainWindow.isDestroyed() || !ctx.mainWindow.isVisible()) {
      return { ok: false };
    }
    if (!senderFrameBelongsToSpace(event, selection.LOCAL_KEY)) return { ok: false };
    ctx.showRemoteAccessSettings();
    return { ok: true };
  });

  // A Space page asks for a native notification about its own Space. The
  // payload carries a name and what happened, never work content; the page
  // already applied the User's mutes.
  ipcMain.handle(CHANNELS.spaceNotify, (event, payload) => {
    const key = ctx.keyOf(event.sender);
    if (key === null) return;
    if (typeof Notification !== "function" || !Notification.isSupported()) return;
    const parsed = notificationFrom(payload);
    if (parsed === null || !allowNotification(notifiedAt, key, Date.now())) return;
    const { title, body, chat, message } = parsed;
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
    notification.on("click", () => {
      forget();
      ctx.showMainWindow();
      const entry = ctx.spaces.get(key);
      if (entry === undefined || entry === null) return;
      void ctx.showSpace(key).catch((error) => ctx.logLoadError("cannot open that Space", key, error));
      if (!entry.view.webContents.isDestroyed()) {
        entry.view.webContents.send(CHANNELS.notificationOpen, { chat, message });
      }
    });
    // Constructing a Notification only prepares it; the operating system shows
    // nothing until this call.
    notification.show();
  });

  // One-click pairing never takes a URL: the Space is the sender's own view.
  // The native dialog inside `connectLocalComputer` is the consent gate, so no
  // renderer can pair this machine without one. Only the one-use code crosses
  // back; the token and polling secret stay in the main process.
  ipcMain.handle(CHANNELS.localComputerConnect, async (event) => {
    const key = ctx.keyOf(event.sender);
    if (key === null) return { ok: false, message: "this page is not a Space" };
    return ctx.connectLocalComputer(key);
  });

  // Only the Local Space page retries its own Local Computer: that Space pairs
  // this machine with the ticket its page session buys, not with a code. The
  // shell reads the origin and the session cookie itself, so the renderer
  // names neither and never sees the cookie.
  ipcMain.handle(CHANNELS.localComputerRetry, async (event) => {
    if (ctx.keyOf(event.sender) !== selection.LOCAL_KEY) {
      return { ok: false, message: "This page is not the Local Space." };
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
      ctx.log("the Local Space session could not be read:", error?.message || String(error));
      return { ok: false, message: "This computer could not read the Local Space session." };
    }
    const cookie = cookies.find((item) => item.name === cookieName && item.value);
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
  ipcMain.handle(CHANNELS.localComputerStatus, (event) => {
    if (ctx.keyOf(event.sender) !== selection.LOCAL_KEY) return null;
    return ctx.localComputerStatusForPage();
  });

  // Only a saved Space view may learn which paired Computer is this machine,
  // and only when the pairing names that same Space. The id lets its page avoid
  // mirroring the screen back to itself; the credential stays in the main process.
  ipcMain.handle(CHANNELS.localComputerId, (event, candidateId) => {
    const key = ctx.keyOf(event.sender);
    if (key === null) return null;
    const spaceUrl = ctx.spaceOriginFor(key);
    if (spaceUrl === null) return null;
    for (const file of [ctx.computerConfigFile(), ctx.cliComputerConfigFile()]) {
      const id = file && localComputerId(ctx.binaryPath(), file, spaceUrl);
      if (id && (candidateId === undefined || candidateId === id)) return id;
    }
    return null;
  });

  // A Space page's native folder picker. Only the Local Space and a Space
  // paired to this machine open the dialog; every other page gets `null`
  // without one appearing. The page never names a starting folder.
  let folderPickerOpen = false;
  ipcMain.handle(CHANNELS.pickLocalFolder, async (event) => {
    const key = ctx.keyOf(event.sender);
    if (key === null || !mayOpenFolderPickerNow(event, key)) return null;
    // One native dialog at a time: a second request while the first is open
    // answers null instead of stacking dialogs over the same window.
    if (folderPickerOpen) return null;
    folderPickerOpen = true;
    try {
      const options = { properties: ["openDirectory"] };
      const result = ctx.mainWindow
        ? await dialog.showOpenDialog(ctx.mainWindow, options)
        : await dialog.showOpenDialog(options);
      if (result.canceled) return null;
      // The window may switch Spaces, the page may navigate to another origin,
      // and the Native dialog itself takes time: return a path only when the
      // same sender still holds its authorization.
      if (!mayOpenFolderPickerNow(event, key)) return null;
      return result.filePaths?.[0] ?? null;
    } catch (error) {
      ctx.log("the folder picker could not open:", error?.message || String(error));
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
  ipcMain.handle(CHANNELS.openLocalWorkspace, async (event, botFolder) => {
    const key = ctx.keyOf(event.sender);
    if (key === null || !mayOpenFolderPickerNow(event, key)) {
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
    const missing = mountProblem(workspace, process.platform, (value) => fs.statSync(value));
    if (missing !== null) return { ok: false, error: missing };
    let realWorkspace;
    let realTarget;
    try {
      fs.mkdirSync(target, { recursive: true });
      realWorkspace = fs.realpathSync(workspace);
      realTarget = fs.realpathSync(target);
    } catch (error) {
      ctx.log("the working directory could not be opened:", error?.message || String(error));
      return { ok: false, error: "That folder could not be opened." };
    }
    // A link inside the Workspace that points elsewhere would open a folder
    // the pairing never gave this Space. Resolve both and compare.
    if (!isPathInside(realWorkspace, realTarget)) {
      return { ok: false, error: "That folder is outside the working directory." };
    }
    let stats;
    try {
      stats = fs.statSync(target);
    } catch (error) {
      ctx.log("the working directory could not be read:", error?.message || String(error));
      return { ok: false, error: "That folder could not be opened." };
    }
    if (!stats.isDirectory()) {
      return { ok: false, error: "That folder could not be opened." };
    }
    let openError;
    try {
      openError = await shell.openPath(target);
    } catch (error) {
      ctx.log("the working directory could not be shown:", error?.message || String(error));
      return { ok: false, error: "That folder could not be opened." };
    }
    if (typeof openError === "string" && openError !== "") {
      ctx.log("the working directory could not be shown:", openError);
      return { ok: false, error: "That folder could not be opened." };
    }
    return { ok: true };
  });

  // The preload resolves a dropped File's path with `webUtils` and sends it
  // here for verification. The answer is the path only when it is a directory
  // this Space's page may see; every refusal is null.
  ipcMain.handle(CHANNELS.verifyDroppedFolder, (event, candidate) => {
    const key = ctx.keyOf(event.sender);
    if (key === null || !mayOpenFolderPickerNow(event, key)) return null;
    if (typeof candidate !== "string" || candidate === "") return null;
    if (!path.isAbsolute(candidate) || CONTROL_CHARACTERS.test(candidate)) return null;
    try {
      return fs.statSync(candidate).isDirectory() ? candidate : null;
    } catch {
      return null;
    }
  });

  // A File the Space's own session may read: `fileId` is a canonical entity id
  // and `fileName` is only a display name. The download goes to a private
  // temp folder and an executable is revealed, never opened.
  ipcMain.handle(CHANNELS.openSpaceFile, async (event, fileId, fileName) => {
    const key = ctx.keyOf(event.sender);
    if (key === null || !mayUseSpaceFilesNow(event, key)) {
      return { ok: false, error: "This page cannot open files from this Space." };
    }
    if (!isValidFileId(fileId)) {
      return { ok: false, error: "That file is not available." };
    }
    const displayName = typeof fileName === "string" ? fileName : "";
    const safeName = safeFileName(displayName);
    let response;
    try {
      response = await downloadSpaceFile(event, key, fileId);
    } catch (error) {
      ctx.log("a Space File could not be downloaded:", error?.message || String(error));
      return { ok: false, error: "That file could not be downloaded." };
    }
    let localPath;
    try {
      const root = openedFilesRoot();
      ensurePrivateDirectory(root);
      const directory = path.join(root, fileId);
      ensurePrivateDirectory(directory);
      localPath = path.join(directory, safeName);
      const temporary = path.join(directory, `.${safeName}.${randomBytes(8).toString("hex")}.tmp`);
      try {
        await writeDownload(response, temporary);
        fs.renameSync(temporary, localPath);
      } catch (error) {
        try { fs.rmSync(temporary, { force: true }); } catch {}
        throw error;
      }
    } catch (error) {
      ctx.log("a Space File could not be saved for opening:", error?.message || String(error));
      return { ok: false, error: "That file could not be opened." };
    }
    // The download can take a while: the page may have switched Space or
    // navigated, and its frame may be gone. Re-check before anything opens.
    if (ctx.keyOf(event.sender) !== key || !mayUseSpaceFilesNow(event, key)) {
      try {
        fs.rmSync(path.dirname(localPath), { recursive: true, force: true });
      } catch {}
      return { ok: false, error: "This page cannot open files from this Space." };
    }
    if (isBlockedExecutable(displayName) || isBlockedExecutable(safeName)) {
      try {
        shell.showItemInFolder(localPath);
      } catch (error) {
        ctx.log("a Space File could not be revealed:", error?.message || String(error));
        return { ok: false, error: "That file could not be opened." };
      }
      return { ok: true, revealed: true };
    }
    let openError;
    try {
      openError = await shell.openPath(localPath);
    } catch (error) {
      ctx.log("a Space File could not be opened:", error?.message || String(error));
      return { ok: false, error: "That file could not be opened." };
    }
    if (typeof openError === "string" && openError !== "") {
      ctx.log("a Space File could not be opened:", openError);
      return { ok: false, error: "That file could not be opened." };
    }
    return { ok: true };
  });

  // The same File written where the User chooses. One save dialog at a time;
  // authorization and the id are checked again after the dialog, and the
  // download lands in a sibling `.tmp` file that is renamed only when whole.
  let saveDialogOpen = false;
  ipcMain.handle(CHANNELS.saveSpaceFileAs, async (event, fileId, fileName) => {
    const key = ctx.keyOf(event.sender);
    if (key === null || !mayUseSpaceFilesNow(event, key)) {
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
      if (!result || result.canceled || typeof result.filePath !== "string" || result.filePath === "") {
        return { ok: true, canceled: true };
      }
      // The dialog is a long await: the page may have switched Space or
      // navigated while it was open. Check the same sender again before a
      // byte crosses.
      if (!mayUseSpaceFilesNow(event, key) || !isValidFileId(fileId)) {
        return { ok: false, error: "This page can no longer save that file." };
      }
      const target = result.filePath;
      const temporary = path.join(
        path.dirname(target),
        `.${path.basename(target)}.${randomBytes(8).toString("hex")}.tmp`,
      );
      try {
        const response = await downloadSpaceFile(event, key, fileId);
        await writeDownload(response, temporary);
        fs.renameSync(temporary, target);
      } catch (error) {
        try { fs.rmSync(temporary, { force: true }); } catch {}
        ctx.log("a Space File could not be saved:", error?.message || String(error));
        return { ok: false, error: "That file could not be saved." };
      }
      return { ok: true };
    } catch (error) {
      ctx.log("the Save As dialog could not open:", error?.message || String(error));
      return { ok: false, error: "That file could not be saved." };
    } finally {
      saveDialogOpen = false;
    }
  });

  // The shell update never crosses into a Space or deployment-root page.
  ipcMain.handle(CHANNELS.updaterState, (event) => {
    if (!ctx.isUpdaterSender(event)) return null;
    return ctx.desktopUpdater?.getState() ?? null;
  });

  ipcMain.handle(CHANNELS.updaterCheck, async (event) => {
    if (!ctx.isUpdaterSender(event) || !ctx.desktopUpdater) return { ok: false };
    return ctx.desktopUpdater.check({ manual: true });
  });

  ipcMain.handle(CHANNELS.updaterDownload, async (event) => {
    if (!ctx.isUpdaterSender(event) || !ctx.desktopUpdater) return { ok: false };
    return ctx.desktopUpdater.download();
  });

  ipcMain.handle(CHANNELS.updaterSetReceiveBeta, (event, enabled) => {
    if (!ctx.isUpdaterSender(event) || !ctx.desktopUpdater) return { ok: false };
    return ctx.desktopUpdater.setReceiveBeta(enabled === true);
  });

  ipcMain.handle(CHANNELS.updaterInstall, async (event, options) => {
    if (!ctx.isUpdaterSender(event) || !ctx.desktopUpdater) return { ok: false };
    return ctx.desktopUpdater.install({ confirmed: options?.confirmed === true });
  });

  ipcMain.handle(CHANNELS.updaterDismiss, (event) => {
    if (!ctx.isUpdaterSender(event) || !ctx.desktopUpdater) return { ok: false };
    return ctx.desktopUpdater.dismiss();
  });

  ipcMain.handle(CHANNELS.updaterReleaseNotes, async (event) => {
    if (!ctx.isUpdaterSender(event) || !ctx.desktopUpdater) return { ok: false };
    try {
      return await ctx.desktopUpdater.openReleaseNotes();
    } catch (error) {
      return { ok: false, message: error?.message || String(error) };
    }
  });
}

// ------------------------------------------------------------------ lifecycle ---

/** What the updater must stop and what its consent dialog may warn about. */

  return { isTrustedPage, isTrustedUiSender, isUpdaterSender, keyOf, pickerRoot, registerIpc, rootForSender };
}

module.exports = createIpc;
Object.assign(module.exports, {
  isSafeBotFolderName,
  safeFileName,
  isValidFileId,
  isBlockedExecutable,
  mountRootFor,
  mountProblem,
});
