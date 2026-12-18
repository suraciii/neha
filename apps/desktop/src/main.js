// Local-first Neha desktop shell.
//
// The shell keeps several Spaces and shows one at a time. Each Space is its own
// view, so switching keeps every Space's session and every page keeps reporting
// the work it waits on through its title. The launcher and the Spaces picker are
// the only trusted pages; a Space page gets narrow methods and never the list
// or the shell updater.
const {
  app,
  BrowserWindow,
  dialog,
  ipcMain,
  Menu,
  net,
  Notification,
  nativeTheme,
  powerSaveBlocker,
  protocol,
  session,
  shell,
  Tray,
  WebContentsView,
} = require("electron");
const { spawn, spawnSync } = require("node:child_process");
const { randomBytes } = require("node:crypto");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const readline = require("node:readline");
const { pathToFileURL } = require("node:url");

const selection = require("./selection");
const { probe, request: sendSpaceRequest, send } = require("./probe");
const { parseSpaceTitle } = require("./title");
const { parseStartupLine, startupUrl } = require("./startup");
const { archiveLegacyHome, hasLegacyLayout } = require("./data-layout");
const {
  ACTION_TARGET,
  CREDENTIAL_REJECTED,
  applyPairing,
  findPairing,
  isLocalComputerAction,
  localComputerActionPhase,
  localComputerConnectFailure,
  localComputerId,
  localComputerStatus,
  machineName,
  migratePairing,
  migrationCandidate,
  prefetchPairings,
  pairingWorkspace,
  pathsOverlap,
  pollRemotePairing,
  randomSecret,
  readPairings,
  refreshPairing,
  removePairing,
  shortDigest,
  spaceKey,
  startRemotePairing,
  stopComputerDaemon,
  workspaceSlug,
  STATUS_TARGET,
} = require("./local-computer");
const { ensureAgentDesktop, MANIFEST } = require("./agent-desktop");
const { ensureOfficeRuntime, MANIFEST: OFFICE_RUNTIME_MANIFEST } = require("./office-runtime");
const logs = require("./logs");
const updater = require("./updater");
const { hidesOnClose, keepsRunningOnClose, quitsWhenAllWindowsClosed } = require("./lifecycle");
const { buildMenuTemplate, relayBlocksPhonePairing } = require("./menu");
const { createTray } = require("./tray");
const {
  detectSystemTimeZone,
  messages: desktopMessages,
  resolveLocale,
  resolveSystemLocale,
  validLocale,
  validTimeZone,
} = require("./i18n");
const { cliInvocation } = require("./cli-process");
const { createSleepBlocker } = require("./power");
const { probeRemoteAccess } = require("./remote-access");

// The shell's public surface: domain state and the functions the domain modules
// share. Symbol values and functions arrive below; the paths and maps are the
// runtime state the shell owns.
const { CHANNELS } = require("./ipc-channels");

/**
 * The shell's runtime state and the functions its domain modules share. It is
 * empty until the constants below fill it and the domain modules are wired in.
 * @type {import("./shell-context").ShellContext}
 */
const ctx = /** @type {any} */ ({});
ctx.REPO_ROOT = path.resolve(__dirname, "../../..");
ctx.START_TIMEOUT_MS = 20_000;
// A crashed Local Computer daemon comes back on a bounded exponential backoff;
// a daemon that never reports Connected is restarted after this wait.
ctx.COMPUTER_RESTART_BASE_MS = 1_000;
ctx.COMPUTER_RESTART_MAX_MS = 60_000;
ctx.COMPUTER_CONNECT_TIMEOUT_MS = 20_000;
ctx.SPACE_STOP_TIMEOUT_MS = 5_000;
ctx.READY_GRACE_MS = 300;
// How long a finished remote Action keeps its Space named as working here.
// The daemon reports the end of an Action, not its start, so a Run's burst of
// short Actions keeps this on continuously and the window lapses soon after
// the work stops.
ctx.REMOTE_ACTION_ACTIVE_MS = 5_000;
ctx.UI_SCHEME = "neha";
ctx.LAUNCHER_URL = `${ctx.UI_SCHEME}://ui/desktop.html`;
ctx.SPACES_URL = `${ctx.UI_SCHEME}://ui/spaces.html`;
ctx.LAUNCHER_KEY = "launcher";
// How many Spaces keep a live view. Each hidden view holds a session and a
// WebSocket, so the cap trades the oldest one for memory; a Space beyond the cap
// reloads from its cookie when it comes back.
ctx.MAX_RESIDENT = 4;
// The picker floats over the Space's page inside a full-window transparent
// overlay. These constants bound the panel card's width, height, and margin.
ctx.PICKER_WIDTH = 320;
ctx.PICKER_HEIGHT = 460;
ctx.PICKER_MARGIN = 12;
ctx.PICKER_GAP = 6;

protocol.registerSchemesAsPrivileged([
  {
    scheme: ctx.UI_SCHEME,
    privileges: { standard: true, secure: true, supportFetchAPI: true, corsEnabled: true },
  },
]);
ctx.server = undefined;
ctx.driverTask = Promise.resolve();
ctx.driverTasksRunning = 0;
ctx.officeTask = Promise.resolve();
ctx.officeTasksRunning = 0;
ctx.mainWindow = undefined;
ctx.tray = undefined;
ctx.launcherView = undefined;
ctx.pickerView = undefined;
ctx.rootView = undefined;
ctx.rootOrigin = null;
ctx.rootActive = false;
ctx.rootReturnKey = null;
ctx.localOrigin = undefined;
ctx.localUrl = null;
ctx.localListening = undefined;
ctx.spaceStopTask = null;
ctx.localRecoveryTask = null;
// A restart stopped the Space and its replacement failed to start. The next
// save (a different port, or turning Remote Access off) must start it again.
ctx.localSpaceNeedsStart = false;
ctx.activeKey = null;
ctx.pickerOpen = false;
ctx.pickerAnchor = null;
ctx.pickerLocale = null;
// The system language the native surfaces were last drawn with. A window
// focus re-reads it so a changed operating-system language reaches the menu,
// tray, and every open page without a restart.
ctx.lastSystemLocale = null;
ctx.quitting = false;
ctx.userQuitting = false;
ctx.cleanupDone = false;
ctx.cleanupTask = null;
ctx.cleanupGeneration = 0;
ctx.desktopUpdater = null;
ctx.confirmingInstall = false;

/**
 * Every Space's Local Computer controller.
 *
 * One Space is the bundled Local Space; each saved Hosted Space may also pair
 * this machine. They share one pairing file and one `NEHA_COMPUTER_HOME`, but
 * each has its own daemon, consent, Workspace, and status.
 */
ctx.computerControllers = new Map();
/**
 * Pairing transactions whose write or rollback may still be running.
 *
 * Stop clears `controller.connect` at once, but the CLI writer it started can
 * still be waiting on the pairing lock. Cleanup and before-quit wait for these
 * so the desktop never exits while a cancelled transaction can still write.
 */
ctx.pairingSessions = new Set();
/** Spaces whose removal is stopping their controller; the menu must not recreate it. */
ctx.removingSpaces = new Set();
/** One Space's live view and what the shell knows about it. */
ctx.spaces = new Map();
/** The saved list, read once and written back through `writeModel`. */
ctx.model = selection.emptyModel();

ctx.desktopLog = logs.configure(app);
// Remote Access keeps this computer awake only while its Local Space runs.
// The manager is inert when Electron has no powerSaveBlocker (unit tests).
ctx.sleepBlocker = createSleepBlocker({
  powerSaveBlocker,
  log: (message) => ctx.log?.(message),
});

ctx.catalogSync = null;
ctx.lastCatalogSync = 0;
ctx.QUIESCE_MAX_ROUNDS = 100;

const createWindows = require("./windows");
const createLocalSpace = require("./local-space");
const createComputer = require("./computer");
const createRemoteLogin = require("./remote-login");
const createDesktopLink = require("./desktop-link");
const createIpc = require("./ipc");

const electron = {
  app, BrowserWindow, dialog, ipcMain, Menu, net, Notification, nativeTheme, protocol, session,
  shell, Tray, WebContentsView,
};
const lib = {
  spawn, spawnSync, randomBytes, fs, os, path, readline, pathToFileURL,
  selection, probe, sendSpaceRequest, send, parseSpaceTitle, parseStartupLine, startupUrl,
  archiveLegacyHome, hasLegacyLayout, applyPairing, findPairing, localComputerId,
  localComputerStatus, isLocalComputerAction, localComputerActionPhase, localComputerConnectFailure,
  CREDENTIAL_REJECTED, machineName, migratePairing, migrationCandidate,
  prefetchPairings,
  pairingWorkspace, pathsOverlap, pollRemotePairing, randomSecret, readPairings,
  refreshPairing, removePairing, spaceKey, startRemotePairing, stopComputerDaemon,
  workspaceSlug, ACTION_TARGET, STATUS_TARGET, ensureAgentDesktop, MANIFEST,
  ensureOfficeRuntime, OFFICE_RUNTIME_MANIFEST, logs, updater,
  hidesOnClose,
  quitsWhenAllWindowsClosed, buildMenuTemplate, createTray, cliInvocation,
  process, fetch: globalThis.fetch, setTimeout: globalThis.setTimeout,
  clearTimeout: globalThis.clearTimeout, setInterval: globalThis.setInterval,
  clearInterval: globalThis.clearInterval, setImmediate: globalThis.setImmediate,
  AbortController: globalThis.AbortController, AbortSignal: globalThis.AbortSignal,
  URL: globalThis.URL, Response: globalThis.Response, TextDecoder: globalThis.TextDecoder,
};

const windows = createWindows({ ctx, electron, lib });
const localSpace = createLocalSpace({ ctx, electron, lib });
const computer = createComputer({ ctx, electron, lib });
const remoteLogin = createRemoteLogin({ ctx, electron, lib });
const desktopLink = createDesktopLink({ ctx, electron, lib });
const ipc = createIpc({ ctx, electron, lib });

function log(...args) {
  const text = args.map((value) => logs.redactText(value));
  ctx.desktopLog.info(...text);
  console.error("[neha-desktop]", ...text);
}

function navigationError(error) {
  const name = error?.name;
  return ["Error", "TypeError", "RangeError", "AbortError"].includes(name) ? name : "Error";
}

/** Load failures name only the public origin and the error type, never a URL. */
function logLoadError(message, origin, error) {
  const place =
    origin === selection.LOCAL_KEY ? "this computer" : logs.redactUrl(origin);
  ctx.log(`${message} at ${place}:`, ctx.navigationError(error));
}

function userDataDir() {
  return app.getPath("userData");
}

function selectionFile() {
  return path.join(ctx.userDataDir(), "desktop-space.json");
}

function legacyAccountFile() {
  return path.join(ctx.userDataDir(), "account.json");
}

function spaceHome() {
  return process.env.NEHA_HOME || path.join(ctx.userDataDir(), "space");
}

function computerHome() {
  return path.join(ctx.userDataDir(), "computer");
}

/**
 * The root under which every new Workspace lives. `NEHA_WORKSPACE_BASE` keeps
 * tests and E2E runs out of the developer's own `~/.neha`.
 */
function workspaceBaseDir() {
  return process.env.NEHA_WORKSPACE_BASE || path.join(os.homedir(), ".neha");
}

/**
 * The Local Space's default Workspace, the same on every client.
 *
 * `~/.neha/local` belongs to the first Local Space. When another saved pairing
 * already overlaps it, this Local Space degrades to `~/.neha/local-<digest>`,
 * matching the CLI's `space_workspace_from`.
 */
function localComputerWorkspace() {
  const base = workspaceBaseDir();
  const local = path.join(base, "local");
  const origin = ctx.localOrigin;
  const key = typeof origin === "string" && origin !== "" ? spaceKey(origin) : null;
  if (key === null) return local;
  for (const file of [ctx.computerConfigFile(), ctx.cliComputerConfigFile()]) {
    if (!file) continue;
    let saved = [];
    try {
      saved = readPairings(ctx.binaryPath(), file).spaces;
    } catch {
      continue;
    }
    if (saved.some((record) => record.space_key !== key && pathsOverlap(local, record.workspace))) {
      return path.join(base, `local-${shortDigest(key)}`);
    }
  }
  return local;
}

/** A Hosted Space's Workspace is a sibling of the Local Space's, never below it. */
function hostedComputerWorkspace(key) {
  return path.join(workspaceBaseDir(), workspaceSlug(key));
}

/** The Workspace older Desktop releases saved for the Local Space. */
function legacyLocalComputerWorkspace() {
  return path.join(ctx.userDataDir(), "workspace");
}

function computerConfigFile() {
  return path.join(ctx.computerHome(), "computer.json");
}

function standardConfigDirectory() {
  if (process.platform === "win32") {
    const base = process.env.LOCALAPPDATA || process.env.APPDATA;
    return base ? path.join(base, "Neha") : null;
  }
  if (process.env.XDG_CONFIG_HOME && path.isAbsolute(process.env.XDG_CONFIG_HOME)) {
    return path.join(process.env.XDG_CONFIG_HOME, "neha");
  }
  return path.join(os.homedir(), ".config", "neha");
}

// Match the CLI's configuration-directory precedence; the desktop daemon uses
// a separate pairing under Electron userData.
function cliComputerConfigFile() {
  const base = ctx.standardConfigDirectory();
  const home = process.env.NEHA_COMPUTER_HOME ??
    (base && process.platform === "win32" ? path.join(base, "computer") : base);
  return home == null ? null : path.join(home, "computer.json");
}

/** The per-Space configuration directory a Local Space's one-use tickets live in. */
function spaceTicketDirectory(origin) {
  const match = /^neha-([^.]+)\.localhost$/.exec(new URL(origin).hostname);
  const config = ctx.standardConfigDirectory();
  if (!match || !config) return null;
  return path.join(config, "spaces", match[1]);
}

function ticketFileFor(origin) {
  const directory = spaceTicketDirectory(origin);
  return directory === null ? null : path.join(directory, "local-computer.ticket");
}

function desktopSessionTicketFileFor(origin) {
  const directory = spaceTicketDirectory(origin);
  return directory === null ? null : path.join(directory, "desktop-session.ticket");
}

function binaryPath() {
  if (process.env.NEHA_BIN) return path.resolve(process.env.NEHA_BIN);
  const name = process.platform === "win32" ? "neha.exe" : "neha";
  if (app.isPackaged) return path.join(process.resourcesPath, name);
  return path.join(ctx.REPO_ROOT, "target", "debug", name);
}

function uiDir() {
  return process.env.NEHA_UI_DIR || (app.isPackaged
    ? path.join(process.resourcesPath, "ui")
    : path.join(ctx.REPO_ROOT, "ui", "dist"));
}

function readModel() {
  try {
    const body = JSON.parse(fs.readFileSync(ctx.selectionFile(), "utf8"));
    const read = selection.readModel(body);
    if (read) return read;
    ctx.log("the saved Space list is unreadable; starting with none");
  } catch {}
  return selection.emptyModel();
}

/**
 * Clears stale SingleOrigin state a previous build saved, and persists it.
 *
 * A SingleOrigin Hosted Space shares its Console's origin, so that origin is
 * not a deployment root and has no `default.<host>` Space. Returning the same
 * model keeps a clean launch from rewriting the file.
 */
function healSavedModel(model) {
  const healed = selection.healModel(model);
  if (healed === model) return model;
  ctx.log("removed stale single-origin entries from the saved Space list");
  try {
    return ctx.writeModel(healed);
  } catch (error) {
    ctx.log("could not save the cleaned Space list:", error.message);
    return healed;
  }
}

/**
 * Replaces the saved list, and returns what is now saved.
 *
 * The list is written to a temporary file beside the saved one and moved
 * into place only after its bytes are on disk, so a reader never sees half
 * a list. The copy in memory changes only after that move: a failed write
 * leaves the previous list, so the next write cannot carry a flag the disk
 * never saw.
 */
function writeModel(next) {
  const body = JSON.stringify(selection.serialize(next), null, 2);
  fs.mkdirSync(ctx.userDataDir(), { recursive: true });
  const file = ctx.selectionFile();
  const temporary = path.join(
    path.dirname(file),
    `.${path.basename(file)}.${process.pid}.${randomBytes(4).toString("hex")}.tmp`,
  );
  try {
    const descriptor = fs.openSync(temporary, "w", 0o600);
    try {
      fs.writeFileSync(descriptor, body);
      fs.fsyncSync(descriptor);
    } finally {
      fs.closeSync(descriptor);
    }
    fs.renameSync(temporary, file);
  } catch (error) {
    try { fs.rmSync(temporary, { force: true }); } catch {}
    throw error;
  }
  try { fs.chmodSync(file, 0o600); } catch {}
  // Windows has no portable way to sync a directory; the file's own bytes
  // are synced already.
  if (process.platform !== "win32") {
    try {
      const directory = fs.openSync(path.dirname(file), "r");
      fs.fsyncSync(directory);
      fs.closeSync(directory);
    } catch {}
  }
  ctx.model = next;

  return ctx.model;
}

/** Records a root whose sign-in page this app actually reached. */
function rememberRoot(value) {
  const root = selection.normalizedRoot(value);
  if (root === null || ctx.model.roots?.includes(root)) return;
  ctx.writeModel({ ...ctx.model, roots: [...(ctx.model.roots ?? []), root] });
}

/**
 * The operating system's own locale, in the User's language priority order.
 *
 * `app.getPreferredSystemLanguages()` is the authoritative list; macOS's
 * `app.getLocale()` only reflects the bundle's localizations. Both may be
 * missing or throw before the app is ready (or under a test harness), so each
 * read is defensive and either failure just falls through to the next source.
 */
function systemLocale() {
  let preferredLanguages = null;
  let fallbackLocale = null;
  try {
    preferredLanguages = app.getPreferredSystemLanguages?.() ?? null;
  } catch {}
  try {
    fallbackLocale = app.getLocale?.() ?? null;
  } catch {}
  return resolveSystemLocale(preferredLanguages, fallbackLocale);
}

function effectiveLocale() {
  return resolveLocale(ctx.model?.locale, systemLocale());
}

/** The saved language and time zone, plus this computer's own values. */
function preferencesView() {
  return {
    locale: validLocale(ctx.model?.locale),
    timeZone: validTimeZone(ctx.model?.timeZone),
    systemLocale: systemLocale(),
    systemTimeZone: detectSystemTimeZone(),
  };
}

/**
 * Tells every open trusted and Space view that the preferences changed.
 *
 * The deployment-root view is deliberately absent: it has no preload bridge
 * and must not learn this computer's settings.
 */
function broadcastPreferencesChanged() {
  const payload = ctx.preferencesView();
  const views = [
    ctx.launcherView,
    ctx.pickerView,
    ...[...ctx.spaces.values()].map((entry) => entry.view),
  ];
  for (const view of views) {
    if (!view || view.webContents?.isDestroyed?.()) continue;
    if (typeof view.webContents?.send !== "function") continue;
    view.webContents.send(CHANNELS.preferencesChanged, payload);
  }
}

/**
 * Re-reads the operating system's language when the window regains focus.
 *
 * "Follow the system" means a language changed in the operating system while
 * Neha was in the background must reach the native menu, the tray, the window
 * title, the Space lists, and every live page. A saved language stays pinned:
 * only the reported `systemLocale` changes in that case.
 */
function refreshSystemLocale() {
  const next = systemLocale();
  if (next === ctx.lastSystemLocale) return;
  ctx.lastSystemLocale = next;
  ctx.applyWindowTitle?.();
  ctx.pushAttention?.();
  ctx.refreshSpaceLists?.();
  ctx.installMenu();
  ctx.broadcastPreferencesChanged?.();
}

/**
 * Saves the User's language choice and refreshes every surface that shows it.
 *
 * `null` restores "follow the system"; an unsupported value is refused. The
 * old `{ initial: true }` sync from a pre-preferences Space client never
 * overrides a saved choice, so a stale `localStorage` cannot win.
 *
 * @param {unknown} value
 * @param {{ initial?: boolean } | undefined} [options]
 * @returns {{ ok: true, locale: "en-US" | "zh-CN" } | { ok: false }}
 */
function setLocale(value, options) {
  if (value !== null && validLocale(value) === null) return { ok: false };
  const safe = value === null ? null : validLocale(value);
  if (
    options?.initial === true &&
    (safe === null || validLocale(ctx.model?.locale) !== null)
  ) {
    return { ok: true, locale: ctx.effectiveLocale() };
  }
  if (validLocale(ctx.model?.locale) !== safe) {
    ctx.writeModel(selection.setLocale(ctx.model, safe));
  }
  ctx.pickerLocale = safe;
  ctx.applyWindowTitle?.();
  ctx.pushAttention?.();
  // An open launcher or picker row names this computer in the new language.
  ctx.refreshSpaceLists?.();
  ctx.installMenu();
  ctx.broadcastPreferencesChanged?.();
  return { ok: true, locale: ctx.effectiveLocale() };
}

/**
 * Saves the User's time-zone choice.
 *
 * `null` restores "follow this computer"; a name the Space cannot resolve is
 * refused rather than persisted. Only the display preferences change: every
 * page re-renders its times and the next WebSocket handshake reports the zone.
 *
 * @param {unknown} value
 * @returns {{ ok: true, timeZone: string | null, systemTimeZone: string | null } | { ok: false }}
 */
function setTimeZone(value) {
  if (value !== null && validTimeZone(value) === null) return { ok: false };
  const safe = value === null ? null : validTimeZone(value);
  if ((validTimeZone(ctx.model?.timeZone) ?? null) !== safe) {
    ctx.writeModel(selection.setTimeZone(ctx.model, safe));
  }
  ctx.broadcastPreferencesChanged?.();
  return { ok: true, timeZone: ctx.model?.timeZone ?? null, systemTimeZone: detectSystemTimeZone() };
}

function labelFor(key) {
  if (key === selection.LOCAL_KEY) return desktopMessages(ctx.effectiveLocale()).menuThisComputer;
  const url = selection.addressOf(ctx.model, key);
  if (url === null) return "";
  const entry = ctx.model.remotes.find((remote) => selection.originKey(remote.url) === key);
  return selection.spaceLabel(url, entry?.label);
}

// Old alpha builds created an Admin with a generated password and signed in
// automatically. The new flow uses the Space's normal account flow, so that
// account has no password its owner knows. Keep the old data in named backups
// and start clean rather than locking the owner out.
function archiveLegacyAutoAdmin() {
  if (!fs.existsSync(ctx.legacyAccountFile())) return;
  const stamp = new Date().toISOString().replace(/[:.]/g, "-");
  for (const name of ["space", "computer", "workspace"]) {
    const source = path.join(ctx.userDataDir(), name);
    if (!fs.existsSync(source)) continue;
    let target = path.join(ctx.userDataDir(), `${name}.pre-login-${stamp}`);
    for (let suffix = 1; fs.existsSync(target); suffix += 1) {
      target = path.join(ctx.userDataDir(), `${name}.pre-login-${stamp}-${suffix}`);
    }
    fs.renameSync(source, target);
    ctx.log(`archived the old ${name} folder at ${target}`);
  }
  const archivedAccount = `${ctx.legacyAccountFile()}.alpha-${stamp}`;
  fs.renameSync(ctx.legacyAccountFile(), archivedAccount);
  ctx.log(`archived the old automatic account at ${archivedAccount}`);
}

/** Archives pre-unification flat Space data before the bundled server starts. */
function archiveLegacySpaceHome() {
  const source = ctx.spaceHome();
  if (!hasLegacyLayout(source)) return;
  const stamp = new Date().toISOString().replace(/[:.]/g, "-");
  for (const name of ["computer", "workspace"]) {
    const old = path.join(ctx.userDataDir(), name);
    if (!fs.existsSync(old)) continue;
    let archived = path.join(ctx.userDataDir(), `${name}.alpha-${stamp}`);
    for (let suffix = 1; fs.existsSync(archived); suffix += 1) {
      archived = path.join(ctx.userDataDir(), `${name}.alpha-${stamp}-${suffix}`);
    }
    fs.renameSync(old, archived);
    ctx.log(`archived the old ${name} data at ${archived}; the Local Computer will pair with the fresh deployment`);
  }
  const target = archiveLegacyHome(source, stamp);
  if (target) {
    ctx.log(`archived the old flat Space data at ${target}; the next local Space starts with the unified layout`);
  }
}

/** Archive failures must not trap the user before the remote chooser opens. */
function archiveLegacyData() {
  const copy = desktopMessages(ctx.effectiveLocale());
  for (const archive of [ctx.archiveLegacySpaceHome, ctx.archiveLegacyAutoAdmin]) {
    try {
      archive();
    } catch (error) {
      const location = ctx.spaceHome();
      // The log keeps the path and the underlying error; the dialog shows only
      // the calm, user-facing explanation.
      ctx.log(`${copy.archiveTitle}: ${location}: ${error?.message || String(error)}`);
      void dialog.showMessageBox(ctx.mainWindow, {
        type: "warning",
        title: copy.archiveTitle,
        message: copy.archiveMessage,
        buttons: [copy.continueLabel],
        noLink: true,
      }).catch(() => {});
    }
  }
}

// ------------------------------------------------------------------- protocol ---

function installUiProtocol() {
  const root = path.resolve(ctx.uiDir());
  protocol.handle(ctx.UI_SCHEME, async (request) => {
    const url = new URL(request.url);
    if (url.hostname !== "ui") {
      return new Response("Not found", { status: 404 });
    }
    const relative = decodeURIComponent(url.pathname).replace(/^\/+/, "") || "index.html";
    const file = path.resolve(root, relative);
    if (file !== root && !file.startsWith(root + path.sep)) {
      return new Response("Not found", { status: 404 });
    }
    return net.fetch(pathToFileURL(file).toString());
  });
}

// --------------------------------------------------------------------- window ---


function broadcastUpdaterState() {
  if (!ctx.desktopUpdater) return;
  const state = ctx.desktopUpdater.getState();
  for (const view of [ctx.launcherView, ctx.pickerView]) {
    if (view && !view.webContents.isDestroyed()) {
      view.webContents.send(CHANNELS.updaterChanged, state);
    }
  }
}

/** Drops the least recently used Space beyond the cap, never the active one. */

/** One pass at a time; ordinary callers are throttled, root returns are not. */
function syncCatalog(force = false) {
  if (ctx.catalogSync !== null) {
    if (!force) return ctx.catalogSync;
    // A return from Your Spaces must read the catalog after any pass already in
    // flight, even when that pass started before the root session changed.
    ctx.catalogSync = ctx.catalogSync.then(() => ctx.startCatalogSync());
    return ctx.catalogSync;
  }
  if (!force && Date.now() - ctx.lastCatalogSync < 15_000) return Promise.resolve(false);
  return ctx.startCatalogSync();
}

function startCatalogSync() {
  ctx.lastCatalogSync = Date.now();
  const running = ctx.syncCatalogNow().finally(() => {
    if (ctx.catalogSync === running) ctx.catalogSync = null;
  });
  ctx.catalogSync = running;
  return ctx.catalogSync;
}

/** Reads at most `limit` bytes from a response before parsing anything. */
async function readLimited(response, limit) {
  const reader = response.body?.getReader();
  if (!reader) {
    const text = await response.text();
    if (text.length > limit) throw new Error("the catalog was too large");
    return text;
  }
  const decoder = new TextDecoder();
  let total = 0;
  let text = "";
  for (;;) {
    const { done, value } = await reader.read();
    if (done) break;
    total += value.byteLength;
    if (total > limit) {
      await reader.cancel();
      throw new Error("the catalog was too large");
    }
    text += decoder.decode(value, { stream: true });
  }
  return text + decoder.decode();
}

async function syncCatalogNow() {
  let changed = false;
  for (const root of selection.catalogRoots(ctx.model)) {
    try {
      const response = await session.defaultSession.fetch(`${root}/api/host/spaces`, {
        redirect: "error",
        signal: AbortSignal.timeout(4_000),
      });
      if (!response.ok) continue;
      const declared = Number(response.headers.get("content-length") ?? "0");
      if (Number.isFinite(declared) && declared > 1_000_000) continue;
      const body = JSON.parse(await ctx.readLimited(response, 1_000_000));
      if (!Array.isArray(body?.spaces) || body.spaces.length > 100) continue;
      // A SingleOrigin deployment answers with its one default Space, whose
      // address is not a subdomain. Ask the deployment when that address
      // appears so the catalog never invents `default.<host>`.
      let singleOrigin = selection.isSingleOriginRoot(ctx.model, root);
      if (
        !singleOrigin &&
        body.spaces.some(
          (space) =>
            typeof space?.address === "string" &&
            space.address.trim().toLowerCase() === "default",
        )
      ) {
        const config = await ctx.fetchHostConfig(root);
        singleOrigin = config?.address_mode === "single_origin";
      }
      const before = new Set(ctx.model.remotes.map((entry) => selection.originKey(entry.url)));
      const merged = selection.mergeCatalog(ctx.model, root, body.spaces, { singleOrigin });
      const kept = new Set(merged.remotes.map((entry) => selection.originKey(entry.url)));
      const dropped = [...before].filter((key) => key !== null && !kept.has(key));
      // A Space the catalog dropped is cleaned up before its row leaves the
      // list. A cleanup that fails keeps the row, so the next pass finds the
      // Space again and retries instead of leaving its page and cookies behind.
      const pending = [];
      for (const key of dropped) {
        if (!(await ctx.dropCatalogSpace(key))) pending.push(key);
      }
      const next = selection.mergeCatalog(ctx.model, root, body.spaces, {
        keep: pending,
        singleOrigin,
      });
      const listChanged = JSON.stringify(next.remotes) !== JSON.stringify(ctx.model.remotes);
      if (JSON.stringify(next) === JSON.stringify(ctx.model)) continue;
      ctx.writeModel(next);
      changed ||= listChanged;
      if (dropped.length > pending.length) await ctx.showAfterDrop();
    } catch (error) {
      ctx.log(`could not read the Spaces at ${root}:`, error.message);
    }
  }
  return changed;
}

/**
 * Stops and forgets everything the shell holds for a Space the catalog no
 * longer lists: its daemon, its pairing, its cookies, and its page.
 *
 * Resolves `false` when any step fails. Its row then stays in the saved
 * list, which is the retryable state: the next catalog pass finds it again.
 */
async function dropCatalogSpace(key) {
  const entry = ctx.spaces.get(key);
  const origin = entry?.origin ?? key;
  try {
    await ctx.forgetComputerController(key);
    if (!(await ctx.clearSpaceCookies(origin))) {
      throw new Error("its cookies could not be cleared");
    }
  } catch (error) {
    ctx.log("could not forget the Space the catalog dropped:", error.message);
    return false;
  }
  if (ctx.rootReturnKey === key) ctx.rootReturnKey = null;
  if (entry) {
    const wasActive = ctx.activeKey === entry.key;
    ctx.spaces.delete(entry.key);
    entry.view.webContents.close();
    if (wasActive) ctx.activeKey = null;
  }

  return true;
}

/** Shows the Space that follows a dropped one, when the dropped one was on screen. */
async function showAfterDrop() {
  if (ctx.activeKey !== null || ctx.rootActive || ctx.pickerOpen) return;
  const next = selection.nextAfterRemoval(ctx.model);
  try {
    if (next) await ctx.showSpace(next);
    else await ctx.showLauncher();
  } catch (error) {
    ctx.logLoadError("the next Space did not open", next, error);
    await ctx.showLauncher();
  }
  ctx.installMenu();
  ctx.applyWindowTitle();
  ctx.pushAttention();
}

/**
 * Reads a Space's public addressing metadata from `/api/space/bootstrap`.
 *
 * Returns `{ addressMode, rootOrigin, deploymentMode? }` only after validating
 * the claim against `origin`, or `null` when the Space is older (404),
 * unreachable, or sends an invalid or spoofed claim.
 */
async function fetchSpaceBootstrap(origin) {
  const key = selection.originKey(origin);
  if (key === null) return null;
  try {
    const info = await sendSpaceRequest(key, {
      method: "GET",
      path: "/api/space/bootstrap",
      headers: { accept: "application/json" },
      timeout: 5_000,
    });
    if (!(info.status >= 200 && info.status < 300)) return null;
    const parsed = JSON.parse(info.body);
    return selection.validateSpaceBootstrap(key, parsed);
  } catch (error) {
    ctx.log("the Space bootstrap could not be read:", error.message);
    return null;
  }
}

/**
 * Reads a deployment's public config from `/api/host/config`.
 *
 * Returns the parsed object only on a 2xx JSON answer, or null when the
 * deployment is unreachable or does not expose it.
 */
async function fetchHostConfig(origin) {
  const key = selection.originKey(origin);
  if (key === null) return null;
  try {
    const info = await sendSpaceRequest(key, {
      method: "GET",
      path: "/api/host/config",
      headers: { accept: "application/json" },
      timeout: 5_000,
    });
    if (!(info.status >= 200 && info.status < 300)) return null;
    return JSON.parse(info.body);
  } catch (error) {
    ctx.log("the deployment config could not be read:", error.message);
    return null;
  }
}

/**
 * Stops one Space's controller and forgets the pairing it owns.
 *
 * The daemon stops first. Then the record under the Space's key goes only
 * when it is the one this controller's Space paired: a record that names
 * another Computer is another Space's and stays, so the removal is reported
 * as unfinished and can be tried again.
 */
async function addRemoteSpace(input, probedBootstrap) {
  const normalized = selection.normalizeRemoteUrl(input);
  let location;
  try {
    location = new URL(normalized);
  } catch {
    throw new Error("the Space address is not valid");
  }
  const key = selection.originKey(normalized);
  // A Subdomain deployment's invitation, setup, login, and device pages live
  // at the deployment root; only a root view can finish their `/__auth`
  // handoff. A SingleOrigin deployment keeps them inside its one Space.
  let singleOriginConsole = false;
  if (selection.isRootEntryPath(location.pathname)) {
    const config = await ctx.fetchHostConfig(key);
    if (config?.address_mode === "subdomain") {
      await ctx.openRoot(key, location.href);
      return;
    }
    // A SingleOrigin Hosted Deployment serves its Console and its one
    // Space from the same origin. That address is the Console, never a
    // Space page, so it may only load in the bridge-less root view.
    singleOriginConsole =
      config?.address_mode === "single_origin" &&
      config?.deployment_mode !== "local" &&
      selection.isConsolePath(location.pathname);
  }
  // Do not follow a redirect here: the Space may redirect to its browser host
  // (`*.localhost`), which Node cannot resolve on Windows. Chromium resolves it
  // when the window loads the address.
  const response = await probe(key);
  if (!(response.status >= 200 && response.status < 400)) {
    throw new Error(`the Space did not answer (${response.status})`);
  }
  // A browser sign-in already probed this Space; asking again would double
  // the one bootstrap read a connection makes. `null` is a probe that found
  // nothing usable, which is different from no probe at all.
  const bootstrap =
    probedBootstrap === undefined ? await ctx.fetchSpaceBootstrap(key) : probedBootstrap;
  if (singleOriginConsole) {
    // The saved Space is the origin; the Console address is only the page the
    // reader asked for, and the root view keeps the way back to the Space.
    const saved = selection.withRemote(ctx.model, `${key}/`, {
      addressMode: "single_origin",
    });
    ctx.writeModel(saved);
    await ctx.openRoot(key, location.href, key, { rememberRoot: false });
    return;
  }
  ctx.writeModel(selection.withRemote(ctx.model, normalized, bootstrap));
  await ctx.showSpace(key, null, false, { bootstrapProbed: true });
}

/**
 * Forgets one Space here.
 *
 * The browser keeps the deployment's root session, which every saved Space
 * shares; ending it to remove one Space would sign out the others. Removing a
 * Space never leaves it or deletes it.
 */
async function removeSpace(key) {
  if (key === selection.LOCAL_KEY) {
    return { ok: false, message: "the Local Space cannot be removed from this app" };
  }
  if (selection.addressOf(ctx.model, key) === null) {
    return { ok: false, message: "that Space is not saved here" };
  }
  if (ctx.rootReturnKey === key) ctx.rootReturnKey = null;
  // Removing a Space stops the Local Computer it started and forgets that one
  // pairing. Every other Space's daemon and pairing stay exactly as they were.
  try {
    await ctx.forgetComputerController(key);
  } catch (error) {
    ctx.log("could not forget the Space's Local Computer pairing:", error.message);
    return {
      ok: false,
      message: "that Space's Local Computer could not be cleaned up; try again",
    };
  }
  const entry = ctx.spaces.get(key);
  // The session lives on the page the Space served, which is not always the
  // address the User typed: a loopback address redirects to the Space's own
  // host, and that host holds the cookie.
  const origin = entry?.origin ?? key;
  // Cookies are scoped by hostname, not port or scheme. When another saved
  // view on the same hostname exists, a cookie seen for this origin may belong
  // to it; forget this row without touching any credential.
  const ambiguous = selection.hasOtherViewOnHost(
    [...ctx.spaces.values(), ...selection.savedViews(ctx.model, ctx.localOrigin)],
    key,
    origin,
  );
  let cookieName = null;
  let hostCookieName = null;
  try {
    const cookies = ambiguous
      ? []
      : await session.defaultSession.cookies.get({ url: origin });
    const candidates = cookies.filter((item) => selection.isSpaceCookie(item.name) && item.value);
    // Without one unambiguous Space credential, leave the server session and
    // every cookie alone.
    if (candidates.length === 1) {
      cookieName = candidates[0].name;
      const response = await send(origin, {
        method: "POST",
        path: "/api/logout/space",
        headers: {
          cookie: `${cookieName}=${candidates[0].value}`,
          accept: "application/json",
          "content-type": "application/json",
        },
        body: "{}",
        timeout: 5_000,
      });
      if (!(response.status >= 200 && response.status < 300)) {
        throw new Error(`the Space refused the sign-out (${response.status})`);
      }
    } else if (!ambiguous) {
      // A SingleOrigin deployment has no separate Space credential: the Host
      // Session is the only cookie, and the Host logs it out at the root.
      const hosts = cookies.filter((item) => selection.isHostCookie(item.name) && item.value);
      if (hosts.length === 1) {
        const cookie = `${hosts[0].name}=${hosts[0].value}`;
        const config = await ctx.fetchHostConfig(origin);
        if (config?.address_mode === "single_origin") {
          // Remember the verified cookie before the request: a failed or
          // timed-out logout must still clear it from the browser.
          hostCookieName = hosts[0].name;
          const response = await sendSpaceRequest(origin, {
            method: "POST",
            path: "/api/host/logout",
            headers: { accept: "application/json", cookie, "content-type": "application/json" },
            body: "{}",
            timeout: 5_000,
          });
          if (!(response.status >= 200 && response.status < 300)) {
            throw new Error(`the deployment refused the sign-out (${response.status})`);
          }
        }
      }
    }
  } catch (error) {
    ctx.log("the Space did not confirm the sign-out:", error.message);
  }
  if (cookieName !== null) await ctx.clearSpaceCookies(origin, cookieName);
  if (hostCookieName !== null) await ctx.clearSpaceCookies(origin, hostCookieName);
  if (entry) {
    const wasActive = ctx.activeKey === entry.key;
    ctx.spaces.delete(entry.key);
    entry.view.webContents.close();
    if (wasActive) ctx.activeKey = null;
  }
  ctx.writeModel(selection.withoutRemote(ctx.model, key));
  // Forgetting the Space is done here; showing the next one is not part of it,
  // so a Space that cannot be reached leaves the removal reported as it is.
  if (ctx.activeKey === null && !ctx.rootActive) {
    const next = selection.nextAfterRemoval(ctx.model);
    try {
      if (next) await ctx.showSpace(next);
      else await ctx.showLauncher();
    } catch (error) {
      ctx.logLoadError("the next Space did not open", next, error);
      await ctx.showLauncher();
    }
  }
  ctx.applyWindowTitle();
  ctx.installMenu();
  ctx.pushAttention();
  ctx.refreshPicker();
  return { ok: true };
}

function renameSpace(key, label) {
  if (key === selection.LOCAL_KEY) return { ok: false, message: "the Local Space has no name" };
  ctx.writeModel(selection.rename(ctx.model, key, label));
  if (ctx.activeKey === key) {
    ctx.applyWindowTitle();
    // The chip and the page's title read the label the shell holds, so the page
    // hears the new one instead of asking for a reload.
    ctx.pushAttention();
  }
  ctx.installMenu();
  ctx.refreshPicker();
  return { ok: true };
}

async function openSavedSpace() {
  // The one read of the saved list; the menu and the picker read it from here.
  ctx.model = ctx.healSavedModel(ctx.readModel());
  const key = selection.nextAfterRemoval(ctx.model);
  if (key === null) {
    await ctx.showLauncher();
    return;
  }
  try {
    await ctx.showSpace(key);
  } catch (error) {
    ctx.logLoadError("the saved Space could not open", key, error);
    if (key === selection.LOCAL_KEY) ctx.showLocalStartFailure(error);
    await ctx.showLauncher();
  }
}

// --------------------------------------------------------------------- picker ---

function desktopUpdateMenuItems() {
  const copy = desktopMessages(ctx.effectiveLocale());
  const state = ctx.desktopUpdater?.getState();
  const version = state?.currentVersion ?? app.getVersion?.() ?? "0.0.0";
  const current = { label: `Neha v${version}`, enabled: false };
  if (!state) return [current, { label: copy.updateCheck, enabled: false }];

  /** @type {string} */
  let label = copy.updateCheck;
  let enabled = true;
  let click = () => void ctx.checkForUpdateFromMenu();
  if (state.status === "checking") {
    label = copy.updateChecking;
    enabled = false;
  } else if (state.status === "downloading") {
    label = copy.updateDownloading(state.availableVersion, Math.round(state.progress));
    enabled = false;
  } else if (state.status === "available") {
    label = copy.updateDownloadEllipsis(state.availableVersion);
    click = () => void ctx.downloadUpdateFromMenu();
  } else if (state.status === "ready") {
    label = copy.updateRestartEllipsis(state.availableVersion);
    click = () => void ctx.installUpdateFromMenu();
  } else if (state.status === "installing") {
    label = copy.updateInstalling;
    enabled = false;
  }
  return [current, { label, enabled, click }];
}

function desktopUpdateAvailableMenu() {
  const copy = desktopMessages(ctx.effectiveLocale());
  const state = ctx.desktopUpdater?.getState();
  if (!state) return [];
  if (state.availableVersion === state.dismissedVersion) return [];
  if (state?.status === "available") {
    return [{
      label: copy.updateAvailable,
      submenu: [
        {
          label: copy.updateDownload(state.availableVersion),
          click: () => void ctx.downloadUpdateFromMenu(),
        },
        { label: copy.updateReleaseNotes, click: () => void ctx.openReleaseNotesFromMenu() },
        { label: copy.updateNotNow, click: () => ctx.desktopUpdater.dismiss() },
      ],
    }];
  }
  if (state?.status !== "ready") return [];
  return [{
    label: copy.updateAvailable,
    submenu: [
      {
        label: copy.updateRestart(state.availableVersion),
        click: () => void ctx.installUpdateFromMenu(),
      },
      { label: copy.updateReleaseNotes, click: () => void ctx.openReleaseNotesFromMenu() },
      { label: copy.updateNotNow, click: () => ctx.desktopUpdater.dismiss() },
    ],
  }];
}

function showMessageDialog(options) {
  const dialogOptions = { noLink: true, ...options };
  if (ctx.quitting) {
    return Promise.resolve({ response: dialogOptions.cancelId ?? -1, checkboxChecked: false });
  }
  if (ctx.mainWindow && !ctx.mainWindow.isDestroyed()) {
    ctx.showMainWindow();
    return dialog.showMessageBox(ctx.mainWindow, dialogOptions);
  }
  return dialog.showMessageBox(dialogOptions);
}

async function checkForUpdateFromMenu() {
  if (!ctx.desktopUpdater) return;
  const copy = desktopMessages(ctx.effectiveLocale());
  const result = await ctx.desktopUpdater.check({ manual: true });
  if (result.supported === false) {
    const answer = await ctx.showMessageDialog({
      type: "info",
      buttons: [copy.cancel, copy.updateViewReleases],
      defaultId: 0,
      cancelId: 0,
      noLink: true,
      message: copy.updateUnsupportedMessage(result.reason, result.message),
      detail: copy.updateUnsupportedDetail,
    });
    if (answer.response === 1) await ctx.openReleaseNotesFromMenu();
  } else if (result.ok && result.status === "upToDate") {
    await ctx.showMessageDialog({
      type: "info",
      buttons: [copy.ok],
      defaultId: 0,
      cancelId: 0,
      noLink: true,
      message: copy.updateUpToDate,
    });
  } else if (result.ok && result.status === "available") {
    const state = ctx.desktopUpdater.getState();
    const answer = await ctx.showMessageDialog({
      type: "info",
      buttons: [copy.updateNotNow, copy.updateDownloadNow],
      defaultId: 1,
      cancelId: 0,
      noLink: true,
      message: copy.updateBetaAvailable(state.availableVersion),
      detail: copy.updateBetaDetail,
    });
    if (answer.response === 1) await ctx.downloadUpdateFromMenu();
    else ctx.desktopUpdater.dismiss();
  } else if (!result.ok && result.error) {
    ctx.log("the update check failed:", result.error);
    dialog.showErrorBox(copy.updateFailedTitle, copy.updateFailedMessage);
  }
}

async function openReleaseNotesFromMenu() {
  if (!ctx.desktopUpdater) return;
  try {
    await ctx.desktopUpdater.openReleaseNotes();
  } catch (error) {
    const copy = desktopMessages(ctx.effectiveLocale());
    ctx.log("could not open the release notes:", error?.message || String(error));
    dialog.showErrorBox(copy.releaseNotesFailedTitle, copy.releaseNotesFailedMessage);
  }
}

async function installUpdateFromMenu() {
  if (!ctx.desktopUpdater || ctx.confirmingInstall) return;
  const copy = desktopMessages(ctx.effectiveLocale());
  const first = await ctx.desktopUpdater.install();
  if (!first.confirmationRequired) {
    if (!first.ok && first.error) {
      ctx.log("the update could not start:", first.error);
      dialog.showErrorBox(copy.updateFailedTitle, copy.updateFailedMessage);
    }
    return;
  }
  ctx.confirmingInstall = true;
  try {
    const state = ctx.desktopUpdater.getState();
    const answer = await ctx.showMessageDialog({
      type: "question",
      buttons: [copy.cancel, copy.updateRestartAction],
      defaultId: 0,
      cancelId: 0,
      noLink: true,
      message: copy.updateRestartConfirm(state.availableVersion),
      detail: first.remoteSession ? copy.updateStopDetailRemote : copy.updateStopDetail,
    });
    if (answer.response !== 1) return;
    const result = await ctx.desktopUpdater.install({ confirmed: true });
    if (!result.ok && result.error) {
      ctx.log("the update could not be installed:", result.error);
      dialog.showErrorBox(copy.updateFailedTitle, copy.updateFailedMessage);
    }
  } finally {
    ctx.confirmingInstall = false;
  }
}

async function downloadUpdateFromMenu() {
  if (!ctx.desktopUpdater) return;
  const result = await ctx.desktopUpdater.download();
  if (!result.ok && result.error) {
    const copy = desktopMessages(ctx.effectiveLocale());
    ctx.log("the update could not be downloaded:", result.error);
    dialog.showErrorBox(copy.updateFailedTitle, copy.updateFailedMessage);
  }
}

function installMenu() {
  const locale = ctx.effectiveLocale();
  const copy = desktopMessages(locale);
  const spaceItems = ctx.model.remotes.map((entry) => {
    const key = selection.originKey(entry.url);
    const known = ctx.spaces.get(key);
    return {
      label: `${ctx.labelFor(key)}${known?.waiting ? ` (${known.waiting})` : ""}`,
      type: "radio",
      checked: ctx.activeKey === key,
      click: () => {
        ctx.showMainWindow();
        void ctx.showSpace(key).catch((error) => ctx.logLoadError("cannot open that Space", key, error));
      },
    };
  });
  if (ctx.model.local) {
    spaceItems.unshift({
      label: copy.menuThisComputer,
      type: "radio",
      checked: ctx.activeKey === selection.LOCAL_KEY,
      click: () => {
        ctx.showMainWindow();
        void ctx.openLocalSpace().catch((error) => {
          ctx.showLocalStartFailure(error);
          void ctx.showLauncher();
        });
      },
    });
  }
  let rootItem = null;
  if (ctx.rootActive && ctx.rootReturnKey !== null) {
    rootItem = {
      label: copy.menuBackTo(ctx.labelFor(ctx.rootReturnKey)),
      click: () => {
        ctx.showMainWindow();
        void ctx.returnToRootSpace().catch((error) =>
          ctx.logLoadError("cannot return to the Space", ctx.rootReturnKey, error),
        );
      },
    };
  } else if (!ctx.rootActive && ctx.activeKey !== null && ctx.activeKey !== ctx.LAUNCHER_KEY) {
    const root = selection.savedRootFor(ctx.model, ctx.activeKey);
    if (root !== null) {
      rootItem = {
        label: copy.menuYourSpaces,
        click: () => {
          ctx.showMainWindow();
          void ctx.openRoot(root, `${root}/`, ctx.activeKey).catch((error) =>
            ctx.logLoadError("cannot open Your Spaces", root, error),
          );
        },
      };
    }
  }
  const active = ctx.activeComputerState();
  const computerStatus = ctx.aggregateComputerStatus();
  const template = buildMenuTemplate({
    platform: process.platform,
    locale,
    quitOnClose: ctx.model.quitOnClose,
    driverState: ctx.aggregateDriverState(),
    driverLabels: copy.driverLabels,
    rootItem,
    spaceItems,
    computerStatus,
    activeComputer: active,
    showComputerSummary: ctx.computerControllers.size > 1,
    remoteAccess: ctx.remoteAccessStatus(),
    updateItems: ctx.desktopUpdateMenuItems(),
    updateAvailableItems: ctx.desktopUpdateAvailableMenu(),
    onOpenSpaces: () => {
      ctx.showMainWindow();
      if (ctx.pickerOpen) {
        ctx.closePicker();
        return;
      }
      void ctx.openPicker(null, validLocale(ctx.model?.locale) ?? ctx.pickerLocale);
    },
    onAddSpace: () => {
      ctx.showMainWindow();
      void ctx.showLauncher();
    },
    onOpenLogsFolder: () => void shell.openPath(path.dirname(logs.logFile(app))),
    onRemoteAccessSettings: () => {
      ctx.showMainWindow();
      ctx.showRemoteAccessSettings();
    },
    onConnectPhone: () => void ctx.connectPhoneFromMenu(),
    onOpenInBrowser: () => void ctx.openLocalSpaceInBrowserFromMenu(),
    onTurnOffRemoteAccess: () => void ctx.turnOffRemoteAccess(),
    onRetryDriver: ctx.retryDriverInstallation,
    onQuitOnClose: setQuitOnClose,
  });
  Menu.setApplicationMenu(Menu.buildFromTemplate(template));
  ctx.tray?.update({
    locale,
    status: computerStatus,
    quitOnClose: ctx.model.quitOnClose === true,
    remoteAccess: ctx.remoteAccessStatus(),
  });
}

/** Saves the close-window preference shared by the menu and the Windows tray. */
function setQuitOnClose(checked) {
  ctx.writeModel(selection.setQuitOnClose(ctx.model, checked === true));
  ctx.installMenu();
  // The launcher's warning about closing the window only holds while
  // this preference's effective behavior keeps the shell running.
  broadcastRemoteAccessChanged(ctx.remoteAccessView());
}

/**
 * Records that the first close-to-tray notice was shown.
 *
 * Resolves false when the notice was already shown or the saved list could
 * not be written: the notice is only worth showing if it stays one-time.
 */
function markKeepRunningNoticeSeen() {
  if (ctx.model?.keepRunningNoticeSeen === true) return false;
  try {
    ctx.writeModel(selection.setKeepRunningNoticeSeen(ctx.model, true));
  } catch (error) {
    ctx.log("could not save the keep-running notice flag:", error.message);
    return false;
  }
  return true;
}

/** The menu's retry reads the spaces this shell knows, not a stale singleton. */
function retryDriverInstallation() {
  const controllers = [...ctx.computerControllers.values()];
  if (controllers.length === 0) {
    const key = ctx.activeComputerState()?.key;
    if (key !== null && key !== undefined) ctx.installDriver(ctx.computerController(key));
    return;
  }
  for (const controller of controllers) ctx.installDriver(controller);
}

function installTray() {
  if (ctx.tray) return;
  ctx.tray = createTray({
    Tray,
    Menu,
    platform: process.platform,
    capture: process.env.NEHA_DESKTOP_CAPTURE,
    iconPath: trayIconPath(),
    locale: ctx.effectiveLocale(),
    status: ctx.aggregateComputerStatus(),
    quitOnClose: ctx.model.quitOnClose === true,
    remoteAccess: ctx.remoteAccessStatus(),
    show: ctx.showMainWindow,
    openRemoteAccessSettings: () => {
      ctx.showMainWindow();
      ctx.showRemoteAccessSettings();
    },
    connectPhone: () => void ctx.connectPhoneFromMenu(),
    openLocalSpaceInBrowser: () => void ctx.openLocalSpaceInBrowserFromMenu(),
    turnOffRemoteAccess: () => void ctx.turnOffRemoteAccess(),
    onQuitOnClose: setQuitOnClose,
    quit: () => app.quit(),
  });
}

/** The status-item icon each platform ships. */
function trayIconPath() {
  if (process.platform === "darwin") {
    return app.isPackaged
      ? path.join(process.resourcesPath, "trayTemplate.png")
      : path.join(ctx.REPO_ROOT, "apps", "desktop", "build", "trayTemplate.png");
  }
  // Windows uses its application icon in both builds: the packaged resource
  // copies build/icon.ico, and development reads the same .ico from the tree.
  // Linux has no status item.
  return app.isPackaged
    ? path.join(process.resourcesPath, "icon.ico")
    : path.join(ctx.REPO_ROOT, "apps", "desktop", "build", "icon.ico");
}

// ------------------------------------------------------------- remote access ---

/** The old token location outside the Space fence; migrated then removed. */
function legacyRelayTokenFile() {
  return path.join(ctx.userDataDir(), "relay-token");
}

/**
 * The file holding the relay invite token, inside the NEHA_HOME fence.
 *
 * A page only ever learns whether one exists; the token itself never crosses
 * back to a renderer or a log.
 */
function relayTokenFile() {
  return path.join(ctx.spaceHome(), "host", "relay-token");
}

/** The longest relay invite token; a longer value is refused unread. */
const RELAY_TOKEN_MAX = 512;

/** Reads one token file, trimmed; a missing, empty, or unreadable file is no token. */
function readRelayTokenFile(file) {
  try {
    const token = fs.readFileSync(file, "utf8").trim();
    return token === "" ? null : token;
  } catch {
    return null;
  }
}

/** Removes one file, logging only its error code; `true` when it is gone. */
function removeFileQuietly(file, message) {
  try {
    fs.rmSync(file, { force: true });
    return true;
  } catch (error) {
    if (message) ctx.log(message, error?.code || "I/O error");
    return false;
  }
}

/**
 * Writes the relay token atomically with owner-only permissions.
 *
 * The temporary file lives in the same directory as the target so the rename
 * replaces it in one step; a failed write removes the temporary file and
 * leaves any previous token untouched. The file and its directory are synced
 * so a crash cannot leave a visible empty token. The legacy file is never
 * touched here: callers remove it only after the new state is committed.
 */
function writeRelayToken(token) {
  const target = ctx.relayTokenFile();
  const dir = path.dirname(target);
  fs.mkdirSync(dir, { recursive: true });
  const temp = path.join(dir, `.relay-token-${process.pid}-${randomBytes(6).toString("hex")}`);
  let fd;
  try {
    fd = fs.openSync(temp, "wx", 0o600);
    fs.writeFileSync(fd, `${token}\n`, "utf8");
    fs.fsyncSync(fd);
    fs.closeSync(fd);
    fd = undefined;
    fs.chmodSync(temp, 0o600);
    fs.renameSync(temp, target);
  } catch (error) {
    if (fd !== undefined) {
      try {
        fs.closeSync(fd);
      } catch {}
    }
    try {
      fs.unlinkSync(temp);
    } catch {}
    throw error;
  }
  try {
    fs.chmodSync(target, 0o600);
  } catch {}
  if (process.platform !== "win32") {
    try {
      const directory = fs.openSync(dir, "r");
      try {
        fs.fsyncSync(directory);
      } finally {
        fs.closeSync(directory);
      }
    } catch {}
  }
}

/**
 * Resolves the saved relay token at the fenced path, migrating a legacy copy.
 *
 * Migration counts as complete only when the fenced copy exists and the old
 * userData copy is gone. A failed write or a failed removal of the old copy
 * reports no token and keeps the old file, so a half-migrated secret is never
 * used as the active token; every read retries the cleanup, so a fixed
 * permission converges on the next read, save, or start.
 *
 * @returns {{ token: string | null, problem: "missing" | "unreadable" | "unmigratable" | "legacy-unremovable" | null }}
 */
function resolveRelayToken() {
  const target = ctx.relayTokenFile();
  const legacy = legacyRelayTokenFile();
  const legacyExists = fs.existsSync(legacy);
  if (fs.existsSync(target)) {
    // Read the fenced copy before touching the legacy one: a damaged or
    // momentarily unreadable target must not take the last usable copy with
    // it. Once the fenced token is readable, removing the old copy can no
    // longer lose the secret.
    const token = readRelayTokenFile(target);
    if (token === null) return { token: null, problem: "unreadable" };
    const parsed = parseRelayToken(token);
    if ("message" in parsed) return { token: null, problem: "unreadable" };
    if (
      legacyExists &&
      !removeFileQuietly(legacy, "the legacy relay invite token file could not be removed:")
    ) {
      return { token: null, problem: "legacy-unremovable" };
    }
    return { token: parsed.token, problem: null };
  }
  if (!legacyExists) return { token: null, problem: "missing" };
  const legacyToken = readRelayTokenFile(legacy);
  if (legacyToken === null) return { token: null, problem: "unreadable" };
  const parsed = parseRelayToken(legacyToken);
  if ("message" in parsed) return { token: null, problem: "unreadable" };
  try {
    writeRelayToken(parsed.token);
  } catch (error) {
    ctx.log("the legacy relay invite token could not be migrated:", error?.code || "I/O error");
    return { token: null, problem: "unmigratable" };
  }
  if (!removeFileQuietly(legacy, "the legacy relay invite token file could not be removed:")) {
    return { token: null, problem: "legacy-unremovable" };
  }
  return { token: parsed.token, problem: null };
}

/** One sentence for a token state that blocked a start or left cleanup pending. */
function relayTokenProblemMessage(problem) {
  if (problem === "unmigratable") {
    return "The saved relay invite token could not be migrated into the Space folder; check its file permissions and try again.";
  }
  if (problem === "legacy-unremovable") {
    return "The legacy relay invite token could not be removed from the old location; check its file permissions and try again.";
  }
  if (problem === "unreadable") {
    return "The saved relay invite token could not be read; enter it again in Remote Access settings.";
  }
  return "Relay Remote Access needs a saved relay invite token; enter it in Remote Access settings.";
}

/** Reads the saved relay token for existence or rollback, never logging it. */
function savedRelayToken() {
  return resolveRelayToken().token;
}

/** Whether one usable relay invite token is saved on this computer. */
function hasRelayToken() {
  return savedRelayToken() !== null;
}

/**
 * Makes sure one usable relay invite token is ready at the fenced path.
 *
 * A cold start can launch a saved relay Local Space before any Remote Access
 * view or save runs. The start asks for this preparation explicitly: it runs
 * the legacy migration and reports whether the relay child has a token file
 * to read, so a missing or unmigratable token fails the start clearly instead
 * of handing the CLI a path that does not exist.
 */
function prepareRelayToken() {
  const { token, problem } = resolveRelayToken();
  return token === null
    ? { ok: false, message: relayTokenProblemMessage(problem) }
    : { ok: true };
}

/**
 * The visible warning for a save whose legacy token copy is still outside
 * the fence. A save reports it instead of claiming success; the next read or
 * retry removes the old copy once permissions allow.
 */
function legacyTokenCleanupWarning() {
  const { problem } = resolveRelayToken();
  return problem === "legacy-unremovable" || problem === "unmigratable"
    ? relayTokenProblemMessage(problem)
    : null;
}

/**
 * Validates a write-only relay token from a trusted save.
 *
 * The token crosses into an HTTP header on the relay connection, so only
 * visible ASCII is accepted: non-ASCII bytes and control characters are
 * refused before trimming, and the trimmed value must be non-empty, contain
 * no spaces, and fit the length limit. The refusal never echoes the value.
 */
function parseRelayToken(value) {
  if (typeof value !== "string") {
    return { ok: false, message: "The relay invite token must be text." };
  }
  for (let index = 0; index < value.length; index += 1) {
    const code = value.charCodeAt(index);
    if (code < 0x20 || code > 0x7e) {
      return {
        ok: false,
        message:
          "The relay invite token must be one line of visible ASCII characters without control characters.",
      };
    }
  }
  const token = value.trim();
  if (token === "") {
    return { ok: false, message: "Enter the relay invite token." };
  }
  if (token.length > RELAY_TOKEN_MAX) {
    return {
      ok: false,
      message: `The relay invite token must be at most ${RELAY_TOKEN_MAX} characters.`,
    };
  }
  if (token.includes(" ")) {
    return { ok: false, message: "The relay invite token must not contain spaces." };
  }
  return { ok: true, token };
}

/** Removes both token copies; the fenced file goes last so a failure cannot resurrect it. */
function removeRelayToken() {
  fs.rmSync(legacyRelayTokenFile(), { force: true });
  fs.rmSync(ctx.relayTokenFile(), { force: true });
}

/** The relay connection state reported by the Local Space child. */
let relayStatus = null;
let relayOrigin = null;
let relayLatencyMs = null;
/** The health probe's own state; only meaningful while connected. */
let relayProbeStatus = null;
let relayProbeReason = null;
let relayProbeGeneration = 0;
let relayProbeAbort = null;

/**
 * Records one relay state and tells the open trusted launcher, menu, and tray
 * when it changed.
 *
 * Every change aborts any in-flight probe and advances the probe generation so
 * a health check from an older connection can never write its latency or
 * failure into a newer state.
 */
function setRelayState(
  status,
  origin = null,
  latency = null,
  probeStatus = null,
  probeReason = null,
) {
  if (relayProbeAbort) {
    const previous = relayProbeAbort;
    relayProbeAbort = null;
    previous.abort();
  }
  const changed =
    relayStatus !== status ||
    relayOrigin !== origin ||
    relayLatencyMs !== latency ||
    relayProbeStatus !== probeStatus ||
    relayProbeReason !== probeReason;
  relayStatus = status;
  relayOrigin = origin;
  relayLatencyMs = latency;
  relayProbeStatus = probeStatus;
  relayProbeReason = probeReason;
  relayProbeGeneration += 1;
  if (changed) {
    if (!ctx.quitting) ctx.installMenu?.();
    broadcastRemoteAccessChanged(ctx.remoteAccessView());
  }
}

/** The probe reason class the view may carry; `invalid` folds into unreachable. */
function probeReasonClass(reason) {
  return reason === "tls" || reason === "host" || reason === "timeout" ? reason : "unreachable";
}

/**
 * Runs one 15-second `/healthz` reachability probe against the connected relay
 * origin, updating the launcher, menu, and tray when it settles.
 */
function probeConnectedRelay(value) {
  setRelayState("connected", value, null, "probing", null);
  const generation = relayProbeGeneration;
  const controller =
    typeof globalThis.AbortController === "function" ? new globalThis.AbortController() : null;
  relayProbeAbort = controller;
  const probeOptions = { timeoutMs: 15_000, fetch: lib.fetch };
  if (controller) {
    const timeoutSignal =
      typeof globalThis.AbortSignal?.timeout === "function"
        ? globalThis.AbortSignal.timeout(15_000)
        : null;
    probeOptions.signal =
      timeoutSignal && typeof globalThis.AbortSignal?.any === "function"
        ? globalThis.AbortSignal.any([controller.signal, timeoutSignal])
        : controller.signal;
  }
  return probeRemoteAccess(value, probeOptions).then(
    (result) => {
      if (relayProbeAbort === controller) relayProbeAbort = null;
      if (generation !== relayProbeGeneration) return result;
      if (relayStatus !== "connected" || relayOrigin !== value) return result;
      if ("reason" in result) {
        const reason = probeReasonClass(result.reason);
        ctx.log(`the relay health probe failed: ${reason}`);
        setRelayState("connected", value, null, "failed", reason);
        return { ok: false, reason };
      }
      setRelayState("connected", value, result.latencyMs, "ok", null);
      return result;
    },
    () => {
      if (relayProbeAbort === controller) relayProbeAbort = null;
      if (generation !== relayProbeGeneration) return { ok: false, reason: "unreachable" };
      if (relayStatus !== "connected" || relayOrigin !== value) {
        return { ok: false, reason: "unreachable" };
      }
      ctx.log("the relay health probe failed: unreachable");
      setRelayState("connected", value, null, "failed", "unreachable");
      return { ok: false, reason: "unreachable" };
    },
  );
}

/**
 * Reports the Local Space child's relay connection to the trusted launcher.
 *
 * `connected` broadcasts immediately and warms Caddy's on-demand certificate
 * through the origin's `/healthz` and reports the probe's own live state; a
 * failed probe logs only its safe class. The token never reaches this state.
 */
const relayReporter = {
  connecting() {
    setRelayState("connecting");
  },
  connected(origin) {
    const value = typeof origin === "string" ? origin : "";
    if (value === "") {
      setRelayState("connected", null, null, null, null);
      ctx.log("the relay connected without an external origin");
      return;
    }
    void probeConnectedRelay(value);
  },
  disconnected() {
    setRelayState("disconnected");
  },
  authFailed() {
    setRelayState("auth_failed");
  },
  reset() {
    setRelayState(null);
  },
};
ctx.relayReporter = relayReporter;

/** What the native menu and tray read to label Remote Access. */
function remoteAccessStatus() {
  const config = selection.remoteAccessConfig(ctx.model);
  const relayActive = config.enabled && config.mode === "relay" && Boolean(ctx.server);
  return {
    enabled: config.enabled,
    mode: config.mode,
    relayUrl: config.relayUrl,
    port: config.port,
    // Connect phone is a Local Space action; without a saved entry there is
    // no Space to open and the launcher is the place to start one.
    hasLocalSpace: Boolean(ctx.model.local),
    // The relay's live state lets the menu and tray disable a pairing action
    // that could only show a QR no phone can reach.
    relayStatus: relayActive ? relayStatus : null,
    relayProbeStatus: relayActive && relayStatus === "connected" ? relayProbeStatus : null,
  };
}

/** The saved Remote Access settings plus what the running shell knows. */
function remoteAccessView() {
  const config = selection.remoteAccessConfig(ctx.model);
  const running = Boolean(ctx.server);
  const relayActive = config.enabled && config.mode === "relay" && running;
  return {
    ...config,
    localOrigin:
      typeof ctx.localOrigin === "string" && ctx.localOrigin !== "" ? ctx.localOrigin : null,
    running,
    // The UI explains the real behavior of closing the window, not the
    // preference alone: macOS and Windows keep running in the tray, while
    // Linux quits with the last window.
    quitOnClose: !keepsRunningOnClose({
      platform: process.platform,
      quitOnClose: ctx.model.quitOnClose,
      capture: Boolean(process.env.NEHA_DESKTOP_CAPTURE),
    }),
    hasRelayToken: hasRelayToken(),
    relayStatus: relayActive ? relayStatus : null,
    relayOrigin: relayActive && relayStatus === "connected" ? relayOrigin : null,
    relayLatencyMs: relayActive && relayStatus === "connected" ? relayLatencyMs : null,
    relayProbeStatus: relayActive && relayStatus === "connected" ? relayProbeStatus : null,
    relayProbeReason:
      relayActive && relayStatus === "connected" && relayProbeStatus === "failed"
        ? relayProbeReason
        : null,
  };
}

/** Tells an open trusted launcher that the Remote Access view changed. */
function broadcastRemoteAccessChanged(view) {
  const contents = ctx.launcherView?.webContents;
  if (!contents || contents.isDestroyed()) return;
  contents.send(CHANNELS.remoteAccessChanged, view);
}

/** Starts or stops the sleep blocker from the three rules it owns. */
function updateSleepPrevention() {
  const config = selection.remoteAccessConfig(ctx.model);
  ctx.sleepBlocker.apply({
    remoteEnabled: config.enabled,
    preventSleep: config.preventSleep,
    spaceRunning: Boolean(ctx.server),
  });
}

/**
 * One Remote Access apply at a time.
 *
 * A launcher save and the menu's Turn off may overlap. Each waits for the
 * previous apply to finish, so the second one reacts to the settings the
 * first actually saved instead of a value it read before that write.
 */
let remoteAccessTask = Promise.resolve();

function queueRemoteAccess(operation) {
  const task = remoteAccessTask.then(operation, operation);
  remoteAccessTask = task.then(() => undefined, () => undefined);
  return task;
}

/** Saves Remote Access settings the trusted launcher asked for. */
function setRemoteAccess(input) {
  return queueRemoteAccess(() => applyRemoteAccess(input));
}

/**
 * Saves and applies one Remote Access record.
 *
 * The settings are validated here, never in the page alone, and a change to a
 * running Local Space restarts it once so the fixed port and injected
 * environment or relay arguments take effect. A write-only invite token is
 * stored atomically before the restart that needs it; a token change alone
 * restarts a running relay Space. A relay address change never reuses the old
 * token: enabling requires a new token, and any other save drops the old one.
 * A refusal keeps the saved model and token untouched. A restart that fails
 * still keeps the settings and returns a warning, so the trusted page can
 * offer Try again instead of pretending the Space runs.
 */
async function applyRemoteAccess(input) {
  const previous = selection.remoteAccessConfig(ctx.model);
  const validated = selection.validateRemoteAccess(input, previous);
  if ("message" in validated) return { ok: false, message: validated.message };
  const next = validated.config;
  const source =
    typeof input === "object" && input !== null ? /** @type {Record<string, any>} */ (input) : {};
  const rawToken = source.relayToken;
  const clearRequested = source.clearRelayToken === true;
  if (clearRequested && rawToken !== undefined) {
    return {
      ok: false,
      message: "Choose either a new relay invite token or clearing the saved one, not both.",
    };
  }
  let token = null;
  if (rawToken !== undefined) {
    const parsed = parseRelayToken(rawToken);
    if ("message" in parsed) return { ok: false, message: parsed.message };
    token = parsed.token;
  }
  const relayUrlChanged = next.relayUrl !== previous.relayUrl;
  if (next.enabled && next.mode === "relay") {
    if (token === null && clearRequested) {
      return {
        ok: false,
        message: "An enabled relay needs an invite token; turn Remote Access off instead.",
      };
    }
    if (token === null && relayUrlChanged) {
      return {
        ok: false,
        message: "The relay address changed; enter the invite token for the new relay.",
      };
    }
    if (token === null) {
      const prepared = prepareRelayToken();
      if (!prepared.ok) return { ok: false, message: prepared.message };
    }
  }
  const sameConfig = selection.sameRemoteAccess(previous, next);
  const tokenChanged = token !== null;
  // A relay address change without a new token invalidates the old token:
  // the saved secret belongs to the previous relay and must never be reused.
  // A clear applies whether or not the config also changed.
  const tokenInvalidated = clearRequested || (relayUrlChanged && token === null);
  const same = sameConfig && !tokenChanged && !tokenInvalidated;
  const hasLocalSpace = Boolean(ctx.model.local);
  // Enabling Remote Access starts a stopped Local Space as part of the same
  // save: the first Save is the whole action. A running Space may also be
  // stopped because its last restart failed; then any save, including turning
  // Remote Access off, must start it again. Both are Local Space actions, so
  // neither happens without a saved Local Space entry.
  const needsStart =
    hasLocalSpace && !ctx.server && (next.enabled || Boolean(ctx.localSpaceNeedsStart));
  // Only a change the child fixes at launch restarts a running Space:
  // preventSleep and drafts saved while Remote Access is off do not. A new
  // relay token changes what the running relay child reads, so it restarts it.
  const restartNeeded =
    selection.needsSpaceRestart(previous, next) ||
    (tokenChanged && next.enabled && next.mode === "relay");
  if (same && !needsStart) {
    const cleanupWarning = legacyTokenCleanupWarning();
    if (
      next.enabled &&
      next.mode === "relay" &&
      Boolean(ctx.server) &&
      relayStatus === "connected" &&
      relayOrigin &&
      relayProbeStatus === "failed"
    ) {
      void probeConnectedRelay(relayOrigin);
    }
    ctx.updateSleepPrevention();
    const view = ctx.remoteAccessView();
    return cleanupWarning === null
      ? { ok: true, view }
      : { ok: true, view, warning: cleanupWarning };
  }
  // The token and the saved list are two files. Write the token first, but
  // restore it when the list write is refused so a failed save leaves both
  // the model and the token exactly as they were.
  // Capture the token currently at the fenced path for rollback. A legacy copy
  // is left untouched until the new token is committed, so a failed model
  // write never loses it.
  const previousToken = tokenChanged ? readRelayTokenFile(ctx.relayTokenFile()) : null;
  if (tokenChanged) {
    try {
      writeRelayToken(token);
    } catch (error) {
      ctx.log("the relay invite token could not be saved:", error?.code || "I/O error");
      return { ok: false, message: "The relay invite token could not be saved." };
    }
  }
  try {
    ctx.writeModel(selection.withRemoteAccess(ctx.model, next));
  } catch (error) {
    if (tokenChanged) {
      try {
        if (previousToken === null) fs.rmSync(ctx.relayTokenFile(), { force: true });
        else writeRelayToken(previousToken);
      } catch (rollbackError) {
        ctx.log(
          "the relay invite token could not be restored:",
          rollbackError?.code || "I/O error",
        );
      }
    }
    throw error;
  }
  let warning;
  if (tokenChanged) {
    // The new token owns the fenced path; any legacy copy is stale now. A
    // failed removal stays visible as a warning instead of silent success.
    warning = legacyTokenCleanupWarning() ?? undefined;
  }
  if (tokenInvalidated) {
    try {
      removeRelayToken();
    } catch (error) {
      ctx.log("the relay invite token could not be removed:", error?.code || "I/O error");
      // Keep the saved settings and the still-present token consistent: put
      // the previous record back before reporting the refusal.
      try {
        ctx.writeModel(selection.withRemoteAccess(ctx.model, previous));
      } catch (rollbackError) {
        ctx.log(
          "the saved Remote Access settings could not be restored:",
          rollbackError?.code || "I/O error",
        );
      }
      return {
        ok: false,
        message: fs.existsSync(legacyRelayTokenFile())
          ? "The legacy relay invite token could not be removed from the old location; check its file permissions and try again."
          : "The relay invite token could not be removed; check its file permissions and try again.",
      };
    }
  }
  ctx.log(
    next.enabled
      ? next.mode === "relay"
        ? `Remote Access is on via relay ${next.relayUrl}`
        : `Remote Access is on at 127.0.0.1:${next.port} for ${next.externalOrigin}`
      : "Remote Access is off",
  );
  try {
    if (needsStart) {
      await ctx.ensureLocalSpace();
      if (ctx.activeKey === selection.LOCAL_KEY && ctx.spaces.has(selection.LOCAL_KEY)) {
        // The retry reconciled the entry and left it offline; load the new
        // origin in place instead of leaving a blank or stale page on screen.
        await ctx.showSpace(selection.LOCAL_KEY);
      }
    } else if (restartNeeded) {
      await ctx.restartLocalSpace();
    }
  } catch (error) {
    ctx.log("the Local Space did not start for Remote Access:", error?.message || String(error));
    const copy = desktopMessages(ctx.effectiveLocale());
    const startWarning =
      error?.portConflict === true
        ? copy.portInUseWarning(next.port)
        : error?.message || copy.startFailureDefault;
    warning =
      warning === undefined || warning === startWarning
        ? startWarning
        : `${startWarning} ${warning}`;
    // A taken port already showed its own, actionable dialog.
    if (error?.portConflict !== true) ctx.showLocalStartFailure(error);
    if (ctx.activeKey === selection.LOCAL_KEY) {
      ctx.activeKey = null;
      await ctx.showLauncher();
    }
  }
  ctx.updateSleepPrevention();
  ctx.installMenu();
  const view = ctx.remoteAccessView();
  broadcastRemoteAccessChanged(view);
  return warning === undefined ? { ok: true, view } : { ok: true, view, warning };
}

/**
 * Probes the proxy origin or re-checks the connected relay origin from the
 * main process.
 *
 * With no origin in relay mode, this re-runs the 15-second reachability check
 * against the active relay origin and updates the launcher, menu, and tray.
 * Otherwise it probes the supplied proxy origin (or the saved proxy address
 * when omitted). The result carries a latency or one reason class, never the
 * configuration or the remote page's content.
 */
async function testRemoteAccess(origin) {
  const config = selection.remoteAccessConfig(ctx.model);
  if (origin === undefined && config.enabled && config.mode === "relay") {
    if (!ctx.server || relayStatus !== "connected" || !relayOrigin) {
      return { ok: false, reason: "unreachable" };
    }
    return probeConnectedRelay(relayOrigin);
  }
  // No argument asks the shell to probe the saved address; an empty string is
  // the page's emptied field and must be refused instead of silently probing
  // the address the User erased.
  const target = origin === undefined ? config.externalOrigin : origin;
  const result = await probeRemoteAccess(target, { fetch: lib.fetch });
  if ("reason" in result) {
    ctx.log(`the Remote Access address could not be reached: ${result.reason}`);
  } else {
    ctx.log(`the Remote Access address answered in ${result.latencyMs} ms`);
  }
  return result;
}

/** The menu's one-click emergency stop; the running Space drops its fixed port. */
function turnOffRemoteAccess() {
  return queueRemoteAccess(async () => {
    const config = selection.remoteAccessConfig(ctx.model);
    if (!config.enabled) return { ok: true, view: ctx.remoteAccessView() };
    return applyRemoteAccess({ ...config, enabled: false });
  });
}

/**
 * Opens the Connect phone dialog in the Local Space.
 *
 * A page that is already open and listening receives one event. A page that
 * is not open is loaded with the `#connect-phone` fragment on its first
 * navigation, which the web client reads at mount. A fresh Space's `/setup`
 * page keeps its own bootstrap token instead: setup comes first.
 *
 * Every refusal is reported as `{ ok: false, message }` so the trusted page
 * can explain it instead of assuming the dialog opened.
 */
async function connectPhoneFromMenu() {
  if (!selection.remoteAccessConfig(ctx.model).enabled) {
    return { ok: false, message: "Remote Access is off." };
  }
  const status = remoteAccessStatus();
  if (relayBlocksPhonePairing(status)) {
    return {
      ok: false,
      message:
        status.relayProbeStatus === "failed"
          ? "Phones cannot reach this Space through the relay yet. Check Remote Access settings before pairing a phone."
          : "The relay is not connected. Check Remote Access settings before pairing a phone.",
    };
  }
  ctx.showMainWindow();
  // No Local Space entry means no Space this action may start; the launcher
  // is where the User chooses This computer first.
  if (!ctx.model.local) {
    try {
      await ctx.showLauncher();
    } catch (error) {
      return { ok: false, message: error?.message || "the launcher could not open" };
    }
    return { ok: false, message: "Start This computer before connecting a phone." };
  }
  try {
    const entry = ctx.spaces.get(selection.LOCAL_KEY);
    const alreadyOpen =
      Boolean(entry) &&
      Boolean(ctx.liveView(entry.view)) &&
      entry.online !== false &&
      Boolean(ctx.server) &&
      Boolean(ctx.localUrl);
    if (alreadyOpen) {
      await ctx.showSpace(selection.LOCAL_KEY);
      const shown = ctx.spaces.get(selection.LOCAL_KEY);
      if (!shown || shown.view.webContents.isDestroyed()) {
        return { ok: false, message: "The Local Space page is not available." };
      }
      // The cached startup URL keeps `/setup#token` for the child's lifetime;
      // a client that finished setup shows `/` in the live view. Only a page
      // still on setup must not receive the dialog request.
      const liveUrl = shown.view.webContents.getURL?.() ?? "";
      if (!isSetupPath(liveUrl)) {
        shown.view.webContents.send(CHANNELS.spaceOpenPhoneConnect);
      }
      return { ok: true };
    }
    await ctx.showSpace(selection.LOCAL_KEY, null, false, { fragment: "connect-phone" });
    return { ok: true };
  } catch (error) {
    ctx.logLoadError("the Connect phone dialog could not open", selection.LOCAL_KEY, error);
    ctx.showLocalStartFailure(error);
    try {
      await ctx.showLauncher();
    } catch {}
    return {
      ok: false,
      message: error?.message || "The Connect phone dialog could not open.",
    };
  }
}

/** Whether a live page is still on the one-time `/setup` screen. */
function isSetupPath(url) {
  try {
    return new URL(String(url)).pathname === "/setup";
  } catch {
    return false;
  }
}

/** The Host Session cookie the running Local Space holds in this session. */
async function localHostSessionCookie(origin) {
  const cookies = await session.defaultSession.cookies.get({ url: origin });
  const cookie = Array.isArray(cookies)
    ? cookies.find((item) => selection.isHostCookie(item.name) && item.value)
    : null;
  return cookie ? { name: cookie.name, value: cookie.value } : null;
}

/**
 * Opens the running Local Space in the system browser.
 *
 * The shell trades its Host Session for a one-use browser handoff code and
 * opens the page with the code in the fragment, so the browser redeems it and
 * clears it without any session credential reaching a URL. Without a session
 * the shell opens the origin normally and lets the sign-in page show.
 */
async function openLocalSpaceInBrowser() {
  const copy = desktopMessages(ctx.effectiveLocale());
  let origin;
  try {
    await ctx.ensureLocalSpace();
    origin = selection.originKey(ctx.localOrigin ?? ctx.localUrl ?? "");
  } catch (error) {
    ctx.log("the Local Space could not open in the browser:", navigationError(error));
    return { ok: false, message: copy.openInBrowserStartFailed };
  }
  if (origin === null) {
    return { ok: false, message: copy.openInBrowserNotRunning };
  }
  let cookie = null;
  try {
    cookie = await localHostSessionCookie(origin);
    if (cookie === null && typeof ctx.ensureLocalSession === "function") {
      await ctx.ensureLocalSession(origin);
      cookie = await localHostSessionCookie(origin);
    }
  } catch (error) {
    ctx.log("the Local Space session could not be read:", navigationError(error));
    cookie = null;
  }
  if (cookie === null) {
    return openBrowserUrl(`${origin}/`, copy);
  }
  let response = await requestBrowserHandoff(origin, cookie);
  if (response === null) {
    return { ok: false, message: copy.openInBrowserFailed };
  }
  if (response.status === 401) {
    // A stale or revoked cookie cannot hand off. Renew the session once from
    // the desktop ticket and retry; when no ticket works, open the sign-in
    // page instead of looping or failing silently.
    let renewed = false;
    if (typeof ctx.exchangeDesktopSessionTicket === "function") {
      try {
        renewed = (await ctx.exchangeDesktopSessionTicket(origin)) === true;
      } catch (error) {
        ctx.log("the Local Space session could not be renewed:", navigationError(error));
      }
    }
    let renewedCookie = null;
    if (renewed) {
      try {
        renewedCookie = await localHostSessionCookie(origin);
      } catch (error) {
        ctx.log("the Local Space session could not be read:", navigationError(error));
      }
    }
    if (renewedCookie === null) {
      ctx.log("the Local Space refused the browser handoff (401); opening the sign-in page");
      return openBrowserUrl(`${origin}/`, copy);
    }
    response = await requestBrowserHandoff(origin, renewedCookie);
    if (response === null) {
      return { ok: false, message: copy.openInBrowserFailed };
    }
    if (response.status === 401) {
      ctx.log(
        "the Local Space refused the browser handoff after renewal (401); opening the sign-in page",
      );
      return openBrowserUrl(`${origin}/`, copy);
    }
  }
  if (response.status < 200 || response.status >= 300) {
    ctx.log(`the Local Space refused the browser handoff (${response.status})`);
    return { ok: false, message: copy.openInBrowserFailed };
  }
  let body = null;
  try {
    body = JSON.parse(response.body);
  } catch {
    body = null;
  }
  const code = typeof body?.code === "string" ? body.code.trim() : "";
  if (code === "") {
    ctx.log("the Local Space returned no browser handoff code");
    return { ok: false, message: copy.openInBrowserFailed };
  }
  return openBrowserUrl(`${origin}/#browser-handoff=${encodeURIComponent(code)}`, copy);
}

/** Requests one browser handoff code through the probe transport. */
async function requestBrowserHandoff(origin, cookie) {
  try {
    // Probe connects to loopback while keeping the `*.localhost` Host, which
    // Node's resolver and fetch cannot do on every platform.
    return await sendSpaceRequest(origin, {
      method: "POST",
      path: "/api/host/session/browser-handoff",
      headers: {
        accept: "application/json",
        "content-type": "application/json",
        cookie: `${cookie.name}=${cookie.value}`,
      },
      body: "{}",
      timeout: 8_000,
    });
  } catch (error) {
    ctx.log(
      "the Local Space browser handoff could not be requested:",
      navigationError(error),
    );
    return null;
  }
}

/** Opens one system-browser URL and reports a failure without its contents. */
async function openBrowserUrl(url, copy = desktopMessages(ctx.effectiveLocale())) {
  try {
    await shell.openExternal(url);
    return { ok: true };
  } catch (error) {
    ctx.log("the browser could not be opened:", navigationError(error));
    return { ok: false, message: copy.browserOpenFailed };
  }
}

/** Tells the User why opening the Local Space in the browser failed. */
function reportOpenInBrowserFailure(result) {
  const copy = desktopMessages(ctx.effectiveLocale());
  const message =
    typeof result?.message === "string" && result.message !== ""
      ? result.message
      : copy.openInBrowserFailed;
  void ctx
    .showMessageDialog({
      type: "error",
      buttons: [copy.ok],
      defaultId: 0,
      cancelId: 0,
      noLink: true,
      message,
    })
    .catch(() => {});
}

/** The menu and tray's Open Local Space in Browser action. */
function openLocalSpaceInBrowserFromMenu() {
  void Promise.resolve()
    .then(() => ctx.openLocalSpaceInBrowser())
    .then((result) => {
      if (result?.ok === false) reportOpenInBrowserFailure(result);
    })
    .catch((error) => {
      ctx.log("the Local Space could not open in the browser:", navigationError(error));
      reportOpenInBrowserFailure(null);
    });
}

// ------------------------------------------------------------------------ ipc ---

/** The Space key a webContents belongs to, or null when it is not one of ours. */
function updaterLocalState() {
  const controllers = [...ctx.computerControllers.values()];
  return {
    spaceRunning: Boolean(ctx.server),
    computerRunning: controllers.some(
      (controller) =>
        controller.daemon ||
        controller.pairing ||
        controller.watcher ||
        controller.connect ||
        controller.pairingRequest,
    ),
    remoteSession: controllers.some(
      (controller) =>
        controller.status === "Being watched remotely" ||
        controller.status === "Controlled remotely",
    ),
  };
}

function fail(error) {
  ctx.log(error?.stack || String(error));
  ctx.desktopUpdater?.stop();
  void ctx.stopAllLocalComputers({ force: true });
  void ctx.stopSpace();
  app.exit(1);
}

function hasLocalServices() {
  return Boolean(
    ctx.pairingSessions.size > 0 ||
    ctx.server ||
    [...ctx.computerControllers.values()].some(
      (controller) =>
        controller.daemon ||
        controller.pairing ||
        controller.watcher ||
        controller.connect ||
        controller.pairingRequest ||
        controller.driverState === "installing",
    ) ||
    ctx.driverTasksRunning > 0 ||
    ctx.officeTasksRunning > 0 ||
    ctx.spaceStopTask ||
    // A start or restart between its stop and start is a live service too;
    // cleanup must wait for it instead of finishing before it spawns.
    ctx.localSpaceTransitionsPending?.() === true,
  );
}

/** A new local service makes every older cleanup completion stale. */
function invalidateCleanup() {
  ctx.cleanupGeneration += 1;
  ctx.cleanupTask = null;
  ctx.cleanupDone = false;
}

function markLocalServiceStarted() {
  ctx.invalidateCleanup();
}

function cleanup() {
  if (ctx.cleanupDone) return Promise.resolve();
  if (ctx.cleanupTask !== null) return ctx.cleanupTask;
  const generation = ++ctx.cleanupGeneration;
  const running = (async () => {
    // Stop an in-flight office runtime install (it removes its staging
    // directory) and wait for it alongside the driver task.
    ctx.cancelOfficeRuntime?.();
    await Promise.all([ctx.stopAllLocalComputers(), ctx.driverTask, ctx.officeTask]);
    // A stopped transaction can still be inside its CLI writer or its
    // conditional rollback; wait for it before this round is called done.
    await Promise.all([...ctx.pairingSessions].map((session) => session.done?.catch(() => {})));
    // A restart between its stop and start would otherwise spawn after this
    // cleanup already looked at an empty shell.
    await ctx.waitForLocalSpaceTransitions?.();
    await ctx.stopSpace();
    // A transition that raced the first stop may have started something; make
    // one more pass so quit and update never leave a child behind.
    await ctx.waitForLocalSpaceTransitions?.();
    await ctx.stopSpace();
    // Files opened from Spaces are temporary copies; quit removes them.
    ctx.clearOpenedFiles?.();
  })();
  const task = running.then(() => {
    if (generation === ctx.cleanupGeneration && ctx.cleanupTask === task && !ctx.hasLocalServices()) {
      ctx.cleanupDone = true;
    }
  }).finally(() => {
    if (ctx.cleanupTask === task) ctx.cleanupTask = null;
  });
  ctx.cleanupTask = task;
  return task;
}

/** The most cleanup rounds one quiesce waits before it reports failure. */

/** Wait until the current local services are stopped and cleanup is complete. */
async function quiesce() {
  for (let round = 0; round < ctx.QUIESCE_MAX_ROUNDS; round += 1) {
    await ctx.cleanup();
    if (ctx.cleanupDone && !ctx.hasLocalServices()) return;
    // A child that never emits "close" would otherwise leave this loop in the
    // microtask queue and starve the "close" event and the installer timeout.
    await new Promise((resolve) => setImmediate(resolve));
  }
  throw new Error("local services did not stop; quit Neha and try again");
}

// The domain modules are assembled here: the shell's surface is the union
// of their exports and the functions this file still owns.
Object.assign(ctx, windows, localSpace, computer, remoteLogin, desktopLink, ipc);

// The functions this file owns. A real CommonJS require keeps a top-level
// function in this module's scope, so the shell binds the references directly.
const shellFunctions = {
  addRemoteSpace,
  archiveLegacyAutoAdmin,
  archiveLegacyData,
  archiveLegacySpaceHome,
  binaryPath,
  broadcastPreferencesChanged,
  broadcastUpdaterState,
  checkForUpdateFromMenu,
  cleanup,
  cliComputerConfigFile,
  computerConfigFile,
  computerHome,
  connectPhoneFromMenu,
  desktopSessionTicketFileFor,
  desktopUpdateAvailableMenu,
  desktopUpdateMenuItems,
  downloadUpdateFromMenu,
  dropCatalogSpace,
  effectiveLocale,
  fail,
  fetchHostConfig,
  fetchSpaceBootstrap,
  hasLocalServices,
  hasRelayToken,
  healSavedModel,
  hostedComputerWorkspace,
  installMenu,
  installTray,
  installUiProtocol,
  installUpdateFromMenu,
  invalidateCleanup,
  labelFor,
  legacyAccountFile,
  legacyLocalComputerWorkspace,
  localComputerWorkspace,
  log,
  logLoadError,
  markKeepRunningNoticeSeen,
  markLocalServiceStarted,
  maybeCapture,
  navigationError,
  openLocalSpaceInBrowser,
  openLocalSpaceInBrowserFromMenu,
  openReleaseNotesFromMenu,
  openSavedSpace,
  preferencesView,
  prepareRelayToken,
  quiesce,
  readLimited,
  readModel,
  refreshSystemLocale,
  relayTokenFile,
  rememberRoot,
  remoteAccessStatus,
  remoteAccessView,
  removeSpace,
  renameSpace,
  retryDriverInstallation,
  selectionFile,
  setLocale,
  setRemoteAccess,
  setTimeZone,
  showAfterDrop,
  showMessageDialog,
  spaceHome,
  standardConfigDirectory,
  startCatalogSync,
  syncCatalog,
  syncCatalogNow,
  systemLocale,
  testRemoteAccess,
  ticketFileFor,
  turnOffRemoteAccess,
  uiDir,
  updateSleepPrevention,
  updaterLocalState,
  userDataDir,
  writeModel,
};
Object.assign(ctx, shellFunctions);

// The lifecycle tests evaluate this file as a script in a VM and replace these
// functions by name; there the declarations are global bindings. Only the test
// harness asks for that bridge, and only then does the shell read them through
// it, so production never depends on a global.
if (globalThis.__nehaTestBridge) {
  for (const name of Object.keys(shellFunctions)) {
    Object.defineProperty(ctx, name, {
      enumerable: true,
      configurable: true,
      get: () => globalThis[name] ?? shellFunctions[name],
      set: (value) => {
        shellFunctions[name] = value;
      },
    });
  }
}

// The lifecycle tests evaluate this file in a VM and reach the shell's
// surface by name. The harness asks for the bridge; production exposes
// nothing beyond this module's own scope.
if (globalThis.__nehaTestBridge) {
  globalThis.__nehaTestBridge.published = { ctx, extras: { selection } };
}

if (!app.requestSingleInstanceLock()) {
  app.quit();
} else {
  // A `neha://join` link is how an invitation page hands its invitation to
  // this app. macOS delivers it as an open-url event; Windows and Linux pass
  // it to the running instance's argv.
  app.on("open-url", (event, url) => {
    event.preventDefault();
    ctx.handleDesktopLink(url);
  });
  app.on("second-instance", (_event, argv) => {
    ctx.showMainWindow();
    for (const argument of argv ?? []) {
      if (typeof argument === "string" && argument.startsWith("neha://")) {
        ctx.handleDesktopLink(argument);
      }
    }
  });
  app.on("activate", ctx.showMainWindow);
  app.on("window-all-closed", () => {
    if (quitsWhenAllWindowsClosed({
      platform: process.platform,
      quitOnClose: ctx.model.quitOnClose,
      quitting: ctx.quitting,
    })) app.quit();
  });
  app.on("before-quit", (event) => {
    const libraryQuit = ctx.desktopUpdater?.consumeLibraryQuit();
    if (libraryQuit?.failed) {
      // BaseUpdater can schedule app.quit before its spawned installer fails.
      // The updater has already restored Ready; keep that recovered app open.
      event.preventDefault();
      return;
    }
    if (ctx.quitting) {
      // A repeated Quit during teardown must not skip the remaining services.
      if (!ctx.cleanupDone) event.preventDefault();
      return;
    }
    ctx.quitting = true;
    ctx.userQuitting = true;
    event.preventDefault();
    ctx.desktopUpdater?.stop();
    void (async () => {
      try {
        await ctx.quiesce();
      } catch (error) {
        // Never quit over a service that is still running, and never leave the
        // refusal as an unhandled rejection. Keep the app usable for a retry.
        ctx.log("Neha could not stop its local services:", error?.message || String(error));
        ctx.quitting = false;
        ctx.userQuitting = false;
        ctx.resumeComputerControllers();
        ctx.installMenu();
        ctx.desktopUpdater?.start();
        const copy = desktopMessages(ctx.effectiveLocale());
        dialog.showErrorBox(copy.quitFailedTitle, copy.quitFailedMessage);
        return;
      }
      app.quit();
    })();
  });
  app.on("will-quit", () => {
    // The shutdown path always releases the sleep blocker, even when a start
    // or stop already ended the Space unexpectedly.
    ctx.sleepBlocker.release();
    ctx.tray?.destroy();
    ctx.tray = null;
  });

  if (process.env.NEHA_DESKTOP_HOME) {
    fs.mkdirSync(process.env.NEHA_DESKTOP_HOME, { recursive: true });
    app.setPath("userData", path.resolve(process.env.NEHA_DESKTOP_HOME));
  }

  app.whenReady().then(async () => {
    // Unpackaged runs do not have an installer that registered the scheme.
    if (!app.isPackaged && process.env.NEHA_DESKTOP_PROTOCOL === "1") {
      app.setAsDefaultProtocolClient("neha");
    }
    ctx.installUiProtocol();
    // Files left from an earlier run are temporary copies; clear them first.
    ctx.clearOpenedFiles?.();
    ctx.model = ctx.healSavedModel(ctx.readModel());
    ctx.lastSystemLocale = ctx.systemLocale();
    ctx.installTray();
    ctx.createWindow();
    ctx.archiveLegacyData();
    ctx.registerIpc();
    // The first pairing read happens while a Space opens; a cold binary
    // would otherwise stall the menu that asks for it.
    void prefetchPairings(ctx.binaryPath(), ctx.computerConfigFile()).catch(() => {});
    ctx.desktopUpdater = updater.createDesktopUpdater({
      app,
      electron: require("electron"),
      userDataDir: ctx.userDataDir,
      spaceHome: ctx.spaceHome,
      quiesce: ctx.quiesce,
      getQuitState: () => ({ quitting: ctx.quitting, cleanupDone: ctx.cleanupDone, userQuitting: ctx.userQuitting }),
      setQuitState: (next) => {
        ctx.quitting = next.quitting;
        ctx.cleanupDone = next.cleanupDone;
      },
      onInstallAborted: ctx.recoverLocalSpaceAfterAbortedInstall,
      localState: ctx.updaterLocalState,
      log: ctx.log,
      logger: ctx.desktopLog.scope("updater"),
      openExternal: (url) => shell.openExternal(url),
    });
    ctx.desktopUpdater.subscribe(() => {
      ctx.installMenu();
      ctx.broadcastUpdaterState();
    });
    ctx.desktopUpdater.start();
    ctx.installMenu();
    try {
      await ctx.openSavedSpace();
    } catch (error) {
      ctx.log(error?.stack || String(error));
      if (error?.cause) ctx.log("cause:", error.cause);
      // A saved Space may be temporarily offline. Keep the choice so the next
      // launch retries it.
      void ctx.stopAllLocalComputers({ force: true });
      await ctx.stopSpace();
      await ctx.showLauncher();
    }
    // Every saved remote Space this computer was explicitly paired with stays
    // online in the background, whichever Space is on screen. A Space without
    // a pairing record is never started or paired here.
    ctx.startSavedComputerControllers();
    // Opening the saved Space comes first, so an invitation link that
    // arrived during startup replaces it instead of racing it.
    ctx.markDesktopLinkReady();
    for (const argument of process.argv ?? []) {
      if (typeof argument === "string" && argument.startsWith("neha://")) {
        ctx.handleDesktopLink(argument);
      }
    }
  }).catch(ctx.fail);
}

// The capture helper stays for the shell's screenshot check.
function maybeCapture() {
  const target = process.env.NEHA_DESKTOP_CAPTURE;
  if (!target || !ctx.mainWindow) return;
  setTimeout(async () => {
    try {
      const shown = ctx.activeView();
      if (!shown) return;
      const image = await shown.webContents.capturePage();
      fs.writeFileSync(target, image.toPNG());
      ctx.log(`wrote ${target}`);
    } catch (error) {
      ctx.log("cannot capture the client:", error.message);
    } finally {
      app.quit();
    }
  }, 1_500);
}
