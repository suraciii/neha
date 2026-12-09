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
  applyPairing,
  findPairing,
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
  spaceKey,
  startRemotePairing,
  stopComputerDaemon,
  workspaceSlug,
  STATUS_TARGET,
} = require("./local-computer");
const { ensureAgentDesktop, MANIFEST } = require("./agent-desktop");
const logs = require("./logs");
const updater = require("./updater");
const { hidesOnClose, quitsWhenAllWindowsClosed } = require("./lifecycle");
const { buildMenuTemplate } = require("./menu");
const { createTray } = require("./tray");
const { createLocalSupervisor } = require("./local-supervisor");
const { cliInvocation } = require("./cli-process");

const REPO_ROOT = path.resolve(__dirname, "../../..");
const DRIVER_LABEL = {
  installing: "Installing app control driver…",
  installed: "App control driver installed",
  unavailable: "App control driver unavailable",
};
const START_TIMEOUT_MS = 20_000;
const SPACE_STOP_TIMEOUT_MS = 5_000;
const READY_GRACE_MS = 300;
const UI_SCHEME = "neha";
const LAUNCHER_URL = `${UI_SCHEME}://ui/desktop.html`;
const SPACES_URL = `${UI_SCHEME}://ui/spaces.html`;
const LAUNCHER_KEY = "launcher";
// How many Spaces keep a live view. Each hidden view holds a session and a
// WebSocket, so the cap trades the oldest one for memory; a Space beyond the cap
// reloads from its cookie when it comes back.
const MAX_RESIDENT = 4;
// The picker's view is larger than the panel it draws: the page keeps a margin
// around the panel so its shadow lands inside the view.
const PICKER_WIDTH = 344;
const PICKER_HEIGHT = 452;
// The page keeps this much space around the panel for its shadow, so the panel
// itself sits on the chip's own corner.
const PICKER_MARGIN = 12;
const PICKER_GAP = 6;

protocol.registerSchemesAsPrivileged([
  {
    scheme: UI_SCHEME,
    privileges: { standard: true, secure: true, supportFetchAPI: true, corsEnabled: true },
  },
]);

let server;
let driverTask = Promise.resolve();
let driverTasksRunning = 0;
let mainWindow;
let tray;
let launcherView;
let pickerView;
let rootView;
let rootOrigin = null;
let rootActive = false;
let rootReturnKey = null;
let localOrigin;
let localUrl = null;
let localListening;
let spaceStopTask = null;
let localRecoveryTask = null;
// The saved choice asked for worker-backed Hosted Computers, but no local
// Supervisor started. The Space then disables its Worker subsystem instead of
// falling back to this computer's directories for Hosted Computers whose files
// are in Docker volumes.
let isolatedSupervisorUnavailable = false;
let activeKey = null;
let pickerOpen = false;
let pickerAnchor = null;
let quitting = false;
let userQuitting = false;
let cleanupDone = false;
let cleanupTask = null;
let cleanupGeneration = 0;
let desktopUpdater = null;
let confirmingInstall = false;

/**
 * Every Space's Local Computer controller.
 *
 * One Space is the bundled Local Space; each saved Hosted Space may also pair
 * this machine. They share one pairing file and one `NEHA_COMPUTER_HOME`, but
 * each has its own daemon, consent, Workspace, and status.
 */
const computerControllers = new Map();
/**
 * Pairing transactions whose write or rollback may still be running.
 *
 * Stop clears `controller.connect` at once, but the CLI writer it started can
 * still be waiting on the pairing lock. Cleanup and before-quit wait for these
 * so the desktop never exits while a cancelled transaction can still write.
 */
const pairingSessions = new Set();
/** Spaces whose removal is stopping their controller; the menu must not recreate it. */
const removingSpaces = new Set();
/** One Space's live view and what the shell knows about it. */
const spaces = new Map();
/** The saved list, read once and written back through `writeModel`. */
let model = selection.emptyModel();

const desktopLog = logs.configure(app);

// The Local Space's local Supervisor. It runs only while the saved choice asks
// for isolated Hosted Computers, and stops through the same cleanup as the
// Space and the Local Computer.
let localSupervisor = createLocalSupervisor({
  log,
  platform: process.platform,
  killTree,
  relay: {
    stdout: (line) => process.stdout.write(`[supervisor] ${line}\n`),
    stderr: (chunk) => {
      process.stderr.write(`[supervisor:err] ${chunk}`);
      desktopLog.scope("supervisor").error(String(chunk).trimEnd());
    },
  },
});

function log(...args) {
  const text = args.map((value) => logs.redactText(value));
  desktopLog.info(...text);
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
  log(`${message} at ${place}:`, navigationError(error));
}

function userDataDir() {
  return app.getPath("userData");
}

function selectionFile() {
  return path.join(userDataDir(), "desktop-space.json");
}

function legacyAccountFile() {
  return path.join(userDataDir(), "account.json");
}

function spaceHome() {
  return process.env.NEHA_HOME || path.join(userDataDir(), "space");
}

function computerHome() {
  return path.join(userDataDir(), "computer");
}

/** The Local Space keeps the Workspace older releases gave it. */
function localComputerWorkspace() {
  return path.join(userDataDir(), "workspace");
}

/** A Hosted Space's Workspace is a sibling of the Local Space's, never below it. */
function hostedComputerWorkspace(key) {
  return path.join(userDataDir(), "workspaces", workspaceSlug(key));
}

function computerConfigFile() {
  return path.join(computerHome(), "computer.json");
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
  const base = standardConfigDirectory();
  const home = process.env.NEHA_COMPUTER_HOME ??
    (base && process.platform === "win32" ? path.join(base, "computer") : base);
  return home == null ? null : path.join(home, "computer.json");
}

function ticketFileFor(origin) {
  const match = /^neha-([^.]+)\.localhost$/.exec(new URL(origin).hostname);
  const config = standardConfigDirectory();
  if (!match || !config) return null;
  return path.join(config, "spaces", match[1], "local-computer.ticket");
}

function binaryPath() {
  if (process.env.NEHA_BIN) return path.resolve(process.env.NEHA_BIN);
  const name = process.platform === "win32" ? "neha.exe" : "neha";
  if (app.isPackaged) return path.join(process.resourcesPath, name);
  return path.join(REPO_ROOT, "target", "debug", name);
}

function uiDir() {
  return process.env.NEHA_UI_DIR || (app.isPackaged
    ? path.join(process.resourcesPath, "ui")
    : path.join(REPO_ROOT, "ui", "dist"));
}

function computerEnv() {
  const env = { ...process.env, NEHA_COMPUTER_HOME: computerHome() };
  delete env.NEHA_PUBLIC_URL;
  return env;
}

function spaceEnv() {
  const env = {
    ...process.env,
    NEHA_HOME: spaceHome(),
    // The bundled Space's `stdio` sandbox denies this directory. The CLI's
    // Computer resolver reads the same variable.
    NEHA_COMPUTER_HOME: computerHome(),
  };
  // The bundled Space is private. A shell configured for a public proxy must
  // not change its origin or cookie host.
  delete env.NEHA_PUBLIC_URL;
  // A running local Supervisor backs the Space's Hosted Computers with
  // Workers. The Space reaches it on loopback, and a Worker's Bot CLI reaches
  // the Space through its bridge as `host.docker.internal`.
  if (localSupervisor.isRunning()) return { ...env, ...localSupervisor.spaceEnv() };
  // Without a Supervisor the Space would run Hosted Computers out of this
  // computer's directories, which are not where a worker-backed Computer's
  // files are. Its Worker subsystem stays disabled until a later start.
  if (isolatedSupervisorUnavailable) return { ...env, NEHA_WORKERS_DISABLED: "true" };
  return env;
}

// ---------------------------------------------------------------- selection ---

function readModel() {
  try {
    const body = JSON.parse(fs.readFileSync(selectionFile(), "utf8"));
    const read = selection.readModel(body);
    if (read) return read;
    log("the saved Space list is unreadable; starting with none");
  } catch {}
  return selection.emptyModel();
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
  fs.mkdirSync(userDataDir(), { recursive: true });
  const file = selectionFile();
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
  model = next;

  return model;
}

/** Records a root whose sign-in page this app actually reached. */
function rememberRoot(value) {
  const root = selection.normalizedRoot(value);
  if (root === null || model.roots?.includes(root)) return;
  writeModel({ ...model, roots: [...(model.roots ?? []), root] });
}

function labelFor(key) {
  if (key === selection.LOCAL_KEY) return "This computer";
  const url = selection.addressOf(model, key);
  if (url === null) return "";
  const entry = model.remotes.find((remote) => selection.originKey(remote.url) === key);
  return selection.spaceLabel(url, entry?.label);
}

// Old alpha builds created an Admin with a generated password and signed in
// automatically. The new flow uses the Space's normal account flow, so that
// account has no password its owner knows. Keep the old data in named backups
// and start clean rather than locking the owner out.
function archiveLegacyAutoAdmin() {
  if (!fs.existsSync(legacyAccountFile())) return;
  const stamp = new Date().toISOString().replace(/[:.]/g, "-");
  for (const name of ["space", "computer", "workspace"]) {
    const source = path.join(userDataDir(), name);
    if (!fs.existsSync(source)) continue;
    let target = path.join(userDataDir(), `${name}.pre-login-${stamp}`);
    for (let suffix = 1; fs.existsSync(target); suffix += 1) {
      target = path.join(userDataDir(), `${name}.pre-login-${stamp}-${suffix}`);
    }
    fs.renameSync(source, target);
    log(`archived the old ${name} folder at ${target}`);
  }
  const archivedAccount = `${legacyAccountFile()}.alpha-${stamp}`;
  fs.renameSync(legacyAccountFile(), archivedAccount);
  log(`archived the old automatic account at ${archivedAccount}`);
}

/** Archives pre-unification flat Space data before the bundled server starts. */
function archiveLegacySpaceHome() {
  const source = spaceHome();
  if (!hasLegacyLayout(source)) return;
  const stamp = new Date().toISOString().replace(/[:.]/g, "-");
  for (const name of ["computer", "workspace"]) {
    const old = path.join(userDataDir(), name);
    if (!fs.existsSync(old)) continue;
    let archived = path.join(userDataDir(), `${name}.alpha-${stamp}`);
    for (let suffix = 1; fs.existsSync(archived); suffix += 1) {
      archived = path.join(userDataDir(), `${name}.alpha-${stamp}-${suffix}`);
    }
    fs.renameSync(old, archived);
    log(`archived the old ${name} data at ${archived}; the Local Computer will pair with the fresh deployment`);
  }
  const target = archiveLegacyHome(source, stamp);
  if (target) {
    log(`archived the old flat Space data at ${target}; the next local Space starts with the unified layout`);
  }
}

/** Archive failures must not trap the user before the remote chooser opens. */
function archiveLegacyData() {
  for (const archive of [archiveLegacySpaceHome, archiveLegacyAutoAdmin]) {
    try {
      archive();
    } catch (error) {
      const location = spaceHome();
      const message = `The old local data at ${location} could not be archived: ${error.message}. Neha will continue, but the Local Computer may need to be paired again.`;
      log(message);
      void dialog.showMessageBox(mainWindow, {
        type: "warning",
        title: "Old local data was not archived",
        message,
        buttons: ["Continue"],
      }).catch(() => {});
    }
  }
}

// ------------------------------------------------------------------- protocol ---

function installUiProtocol() {
  const root = path.resolve(uiDir());
  protocol.handle(UI_SCHEME, async (request) => {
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

function createWindow() {
  mainWindow = new BrowserWindow({
    width: 1200,
    height: 800,
    minWidth: 720,
    minHeight: 520,
    backgroundColor: "#ffffff",
    // The window paints its own ground until the first view is attached; a
    // window that waited for a page's first paint would never show one.
    show: true,
    title: "Neha",
    icon: app.isPackaged
      ? path.join(process.resourcesPath, "icon.png")
      : path.join(REPO_ROOT, "apps", "desktop", "build", "icon.png"),
    autoHideMenuBar: true,
    webPreferences: {
      contextIsolation: true,
      sandbox: true,
      nodeIntegration: false,
      preload: path.join(__dirname, "preload.js"),
    },
  });
  installMenu();

  mainWindow.on("resize", () => layout());
  mainWindow.on("close", (event) => {
    if (hidesOnClose({
      platform: process.platform,
      quitting,
      quitOnClose: model.quitOnClose,
      capture: process.env.NEHA_DESKTOP_CAPTURE,
    })) {
      event.preventDefault();
      mainWindow.hide();
    }
  });
  mainWindow.on("closed", () => {
    mainWindow = null;
  });
  session.defaultSession.setPermissionRequestHandler((_contents, _permission, callback) => {
    callback(false);
  });
}

/** Bring the shell back from the Dock, tray, or a second launch. */
function showMainWindow() {
  if (quitting) return;
  if (!mainWindow || mainWindow.isDestroyed()) {
    createWindow();
    const active = liveView(activeView());
    if (active) {
      attach(active);
      applyWindowTitle();
    } else if (liveView(launcherView)) {
      rootActive = false;
      activeKey = LAUNCHER_KEY;
      attach(launcherView);
      applyWindowTitle();
      installMenu();
    } else {
      showLauncher();
    }
  } else {
    if (mainWindow.isMinimized()) mainWindow.restore();
    mainWindow.show();
    mainWindow.focus();
  }
  if (process.platform === "darwin" && typeof app.focus === "function") {
    app.focus({ steal: true });
  }
}

/** A view that runs one page, with the shell's preload and no Node. */
function createView(
  url,
  entry = null,
  kind = url.startsWith(UI_SCHEME) ? "trusted" : "space",
) {
  const view = new WebContentsView({
    webPreferences: {
      session: session.defaultSession,
      contextIsolation: true,
      sandbox: true,
      nodeIntegration: false,
      preload: path.join(__dirname, "preload.js"),
      additionalArguments: kind === "trusted" ? [] : [`--neha-${kind}`],
    },
  });
  const contents = view.webContents;
  contents.setWindowOpenHandler(({ url: opened }) => {
    if (isExternalHttp(opened)) void shell.openExternal(opened);
    return { action: "deny" };
  });
  // A Space page keeps its own origin, except the loopback-to-canonical
  // `*.localhost` redirect and the deployment root's one Space sign-in page.
  // The root page has its own view and may only return through one handoff.
  const spaceKey = kind === "space" ? selection.originKey(url) : null;
  const viewRoot = kind === "root" ? selection.normalizedRoot(url) : null;
  const guardNavigation = (event, next, redirect) => {
    if (viewRoot !== null) {
      const handoff = selection.rootHandoff(viewRoot, next);
      if (handoff) {
        event.preventDefault();
        void openRootHandoff(handoff).catch((error) =>
          logLoadError("could not open the Space from Your Spaces", handoff.key, error),
        );
        return;
      }
    }
    if (spaceKey !== null && selection.canonicalRootLogin(spaceKey, next)) {
      event.preventDefault();
      const root = selection.hostedRootFor(spaceKey);
      if (root !== null && entry?.loading) {
        entry.rootRedirect = next;
      } else if (root !== null && activeKey === spaceKey) {
        void openRoot(root, next, spaceKey).catch((error) =>
          logLoadError("could not open Your Spaces", root, error),
        );
        return;
      }
    }
    if (!navigationAllowed(spaceKey, next, viewRoot)) {
      event.preventDefault();
      log(`blocked a ${redirect ? "redirect" : "navigation"} to ${logs.redactUrl(next)}`);
    }
  };
  contents.on("will-navigate", (event, next) => guardNavigation(event, next, false));
  contents.on("will-redirect", (event, next) => guardNavigation(event, next, true));
  if (entry) {
    // The page a Space shows is what the shell remembers: the invitation it
    // consumed, the canonical host a loopback address redirected to.
    const shown = (_event, next) => notePage(entry, next);
    contents.on("did-navigate", shown);
    contents.on("did-navigate-in-page", (event, next, isMainFrame) => {
      if (isMainFrame) shown(event, next);
    });
    contents.on("did-fail-load", (_event, _code, _text, _url, isMainFrame) => {
      if (isMainFrame) setOnline(entry, false);
    });
  }
  return view;
}

/** Records the origin of the page a Space shows, and settles its saved address. */
function notePage(entry, url) {
  const shownOrigin = selection.originKey(url);
  // The root sign-in page is a page for this Space, but it is not the Space's
  // origin. Keep the saved address, its cookies, and its saved row bound to the
  // Space; a root page must never settle into another entry.
  const ownsPage =
    shownOrigin === entry.origin || selection.canonicalLocalRedirect(entry.origin, url);
  // Only a navigation that committed reaches here: the error page a failed load
  // draws does not.
  setOnline(entry, true);
  if (selection.canonicalRootLogin(entry.origin, url)) {
    rememberRoot(selection.rootOriginFor(entry.origin));
  }
  if (!ownsPage) return;
  entry.origin = shownOrigin;
  const settled = selection.settledRemoteUrl(model, url);
  if (settled && selection.originKey(settled) === shownOrigin) settleEntry(entry, settled);
}

/**
 * Points a saved Space at the page it serves now.
 *
 * The key is the address's origin, so settling moves the entry: the same view
 * answers to the new key, and the stored list and the active Space follow. The
 * addresses the shell shows and signs out of are the ones that work.
 */
function settleEntry(entry, url) {
  const nextKey = selection.originKey(url);
  if (nextKey === null || nextKey === selection.LOCAL_KEY) return;
  // Only the Space the User left on keeps the last choice: a Space that moved
  // in the background does not become the one a launch opens.
  const wasLast = model.last === entry.key;
  const settled = selection.withRemote(model, url);
  writeModel({ ...settled, last: wasLast ? nextKey : model.last });
  const wasActive = activeKey === entry.key;
  // A Space that settles to the origin it really serves keeps the Local
  // Computer controller it already had, under the Space's new key.
  const controller = computerControllers.get(entry.key);
  if (controller) {
    computerControllers.delete(entry.key);
    controller.key = nextKey;
    computerControllers.set(nextKey, controller);
  }
  spaces.delete(entry.key);
  entry.key = nextKey;
  entry.url = url;
  spaces.set(nextKey, entry);
  if (wasActive) activeKey = nextKey;
  installMenu();
  applyWindowTitle();
}

/** Records whether a Space's page answers. */
function setOnline(entry, online) {
  if (entry.online === online) return;
  entry.online = online;
  refreshPicker();
}

function isExternalHttp(value) {
  try {
    return new URL(value).protocol === "https:";
  } catch {
    return false;
  }
}

function navigationAllowed(spaceKey, value, viewRoot = null) {
  if (viewRoot !== null) return selection.rootNavigationAllowed(viewRoot, value);
  let next;
  try {
    next = new URL(value);
  } catch {
    return false;
  }
  if (next.protocol === UI_SCHEME && next.hostname === "ui") return spaceKey === null;
  if (spaceKey === null) return false;
  if (next.origin === spaceKey) return true;
  return (
    selection.canonicalLocalRedirect(spaceKey, next.href) ||
    selection.canonicalRootLogin(spaceKey, next.href)
  );
}

/** Places the active view and the picker at the window's own size. */
function layout() {
  if (!mainWindow) return;
  const [width, height] = mainWindow.getContentSize();
  const active = liveView(activeView());
  if (active) active.setBounds({ x: 0, y: 0, width, height });
  if (pickerOpen && liveView(pickerView)) {
    const bounds = pickerBounds(width, height);
    pickerView.setBounds(bounds);
  }
}

function pickerBounds(width, height) {
  const anchor = pickerAnchor;
  const panelHeight = Math.min(PICKER_HEIGHT, height - 16);
  // Where the panel's own corner goes, then the view that holds it.
  const panelX = anchor ? anchor.x - 4 : Math.round((width - 320) / 2);
  const panelY = anchor ? anchor.y + anchor.height + PICKER_GAP : 56;
  const x = Math.max(0, Math.min(panelX - PICKER_MARGIN, width - PICKER_WIDTH));
  const y = Math.max(0, Math.min(panelY - PICKER_MARGIN, height - panelHeight));
  return { x, y, width: PICKER_WIDTH, height: panelHeight };
}

function liveView(view) {
  return view && !view.webContents?.isDestroyed?.() ? view : null;
}

function activeView() {
  if (rootActive) return rootView ?? null;
  if (activeKey === LAUNCHER_KEY) return launcherView ?? null;
  const entry = spaces.get(activeKey);
  return entry ? entry.view : null;
}

/** Shows one view alone, in front of the picker. */
function attach(view) {
  if (!mainWindow || !liveView(view)) return;
  removeView(view);
  mainWindow.contentView.addChildView(view);
  for (const known of allViews()) {
    if (known !== view) removeView(known);
  }
  if (pickerOpen && liveView(pickerView)) mainWindow.contentView.addChildView(pickerView);
  layout();
}

function removeView(view) {
  if (!mainWindow || !view) return;
  try {
    mainWindow.contentView.removeChildView(view);
  } catch {}
}

function allViews() {
  const views = [];
  if (launcherView) views.push(launcherView);
  if (rootView) views.push(rootView);
  for (const entry of spaces.values()) views.push(entry.view);
  if (pickerView) views.push(pickerView);
  return views;
}

function showLauncher() {
  if (!mainWindow) throw new Error("the desktop window is not open");
  if (!liveView(launcherView)) launcherView = createView(LAUNCHER_URL);
  rootActive = false;
  activeKey = LAUNCHER_KEY;
  log("loading the Space chooser");
  attach(launcherView);
  void launcherView.webContents.loadURL(LAUNCHER_URL);
  mainWindow.setTitle("Neha");
  installMenu();
  maybeCapture();
}

// ---------------------------------------------------------------------- space ---

function startSpace(useLocalComputer) {
  return new Promise((resolve, reject) => {
    const binary = binaryPath();
    if (!fs.existsSync(binary)) {
      reject(new Error(`the Space binary was not found at ${binary}`));
      return;
    }
    const ui = uiDir();
    for (const file of ["index.html", "desktop.html", "spaces.html"]) {
      if (!fs.existsSync(path.join(ui, file))) {
        reject(new Error(`the client build is missing ${file} at ${ui}`));
        return;
      }
    }

    let listening;
    let setup;
    let browser;
    let settled = false;
    const invocation = cliInvocation(binary, ["serve", "--port", "0", "--ui", ui]);
    const child = spawn(invocation.command, invocation.args, {
      env: { ...spaceEnv(), ...invocation.env },
      stdio: ["ignore", "pipe", "pipe"],
      windowsHide: true,
    });
    server = child;
    markLocalServiceStarted();

    const finish = () => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      resolve({ child, listening, setup, browser });
    };
    const fail = (error) => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      if (server === child) server = undefined;
      killTree(child);
      reject(error);
    };
    const timer = setTimeout(() => fail(new Error("the Space did not start in time")), START_TIMEOUT_MS);

    readline.createInterface({ input: child.stdout }).on("line", (line) => {
      process.stdout.write(`[space] ${line}\n`);
      const parsed = parseStartupLine(line);
      if (!parsed) return;
      if (parsed.listening) {
        listening = parsed.listening;
        setTimeout(finish, READY_GRACE_MS);
      }
      if (parsed.setup) setup = parsed.setup;
      if (parsed.browser) browser = parsed.browser;
    });
    child.stderr.on("data", (chunk) => {
      process.stderr.write(`[space] ${chunk}`);
      desktopLog.scope("space").error(String(chunk).trimEnd());
    });
    child.once("error", (error) => fail(error));
    child.once("exit", (code, signal) => {
      if (server === child) server = undefined;
      fail(new Error(`the Space exited before it was ready (${code ?? signal})`));
    });
  });
}

async function discoverOrigin(loopback) {
  const response = await fetch(`${loopback}/`, { redirect: "manual" });
  if (!response.ok && !(response.status >= 300 && response.status < 400)) {
    throw new Error(`the Space did not answer at ${loopback} (${response.status})`);
  }
  const location = response.headers.get("location");
  if (location) return new URL(location, loopback).origin;
  return new URL(loopback).origin;
}

function killTree(child, signal = "SIGTERM") {
  if (!child || child.exitCode !== null || child.signalCode !== null) return;
  if (process.platform === "win32" && child.pid) {
    spawnSync("taskkill", ["/PID", String(child.pid), "/T", "/F"], {
      stdio: "ignore",
      windowsHide: true,
    });
    return;
  }
  child.kill(signal);
}

function waitForChildClose(child) {
  if (!child || child.exitCode !== null || child.signalCode !== null) return Promise.resolve();
  return new Promise((resolve) => child.once("close", resolve));
}

async function closeSpace(child) {
  const closed = waitForChildClose(child);
  killTree(child);
  let timer;
  const stopped = await Promise.race([
    closed.then(() => true),
    new Promise((resolve) => {
      timer = setTimeout(() => resolve(false), SPACE_STOP_TIMEOUT_MS);
    }),
  ]);
  clearTimeout(timer);
  if (stopped) return;
  log("the local Space did not stop in time; killing it");
  killTree(child, "SIGKILL");
  await Promise.race([closed, new Promise((resolve) => setTimeout(resolve, 1_000))]);
}

function stopSpace() {
  if (spaceStopTask !== null) return spaceStopTask;
  const child = server;
  if (!child || child.exitCode !== null || child.signalCode !== null) {
    server = undefined;
    return Promise.resolve();
  }
  const task = closeSpace(child).finally(() => {
    if (server === child) server = undefined;
    if (spaceStopTask === task) spaceStopTask = null;
  });
  spaceStopTask = task;
  return task;
}

/**
 * Starts the local Supervisor the saved choice asks for, before the Space.
 *
 * A machine without a supported container engine keeps its Local Space: the
 * Space starts as it does without isolated Hosted Computers, and a native
 * dialog says why and offers to turn the choice off. Nothing degrades
 * silently, and a Supervisor that is still stopping goes before a new one.
 */
async function startLocalSupervisor() {
  markLocalServiceStarted();
  await localSupervisor.stop();
  try {
    await localSupervisor.start(binaryPath());
  } catch {
    await localSupervisor.stop();
    isolatedSupervisorUnavailable = true;
    reportSupervisorUnavailable();
  }
}

function reportSupervisorUnavailable() {
  void showMessageDialog({
    type: "info",
    buttons: ["Turn off", "Not now"],
    defaultId: 1,
    cancelId: 1,
    message: "Isolated Hosted Computers are not available",
    detail:
      "Neha could not reach a supported container engine on this computer. The Local Space keeps running, and its Hosted Computers stay offline and keep their Docker Workspaces, so their files are never mistaken for this computer's files. " +
      "This computer's Local Computer still works. Isolated Hosted Computers need Docker, OrbStack, or Colima; turn the choice off to run Hosted Computers from this computer's directories instead.",
  })
    .then((answer) => {
      if (answer.response === 0) writeModel(selection.withIsolatedComputers(model, false));
    })
    .catch(() => {});
}

/**
 * Says the Local Space's Worker-backed Computers are offline.
 *
 * Registration failing after the Space started is not a reason to restart the
 * Space without its Supervisor: every Hosted Computer of this Local Space is
 * worker-backed while the Supervisor runs, and their files live in Docker
 * volumes. A restart without the environment would silently switch them back
 * to the host Workspace, where their files are not. Keeping the worker-backed
 * Space makes the outage explicit and leaves the Local Computer alone.
 */
function reportSupervisorRegistrationFailed() {
  void showMessageDialog({
    type: "warning",
    buttons: ["OK"],
    defaultId: 0,
    message: "Isolated Hosted Computers are offline",
    detail:
      "The Local Space started with its local Supervisor, but the Supervisor could not register the Space's new address. " +
      "Hosted Computers stay offline and keep their Docker Workspaces, so they are never mistaken for this computer's files. " +
      "Quit Neha and open the Local Space again to retry. The Local Computer still works.",
  }).catch(() => {});
}

/** Starts the bundled Local Space once and remembers the page it serves. */
async function ensureLocalSpace(useLocalComputer, useIsolatedComputers = isolatedComputersWanted()) {
  if (localRecoveryTask !== null) await localRecoveryTask;
  if (localUrl) return localUrl;
  log("starting the local Space");
  // The Supervisor comes first, so the Space finds it listening when it
  // starts. One that could not start leaves the Space as it is without one.
  isolatedSupervisorUnavailable = false;
  if (useIsolatedComputers) await startLocalSupervisor();
  let started = await startSpace(useLocalComputer);
  if (localSupervisor.isRunning()) {
    try {
      await localSupervisor.registerSpace(new URL(started.listening).port);
    } catch (error) {
      // The Space started believing a Supervisor backs its Hosted Computers.
      // Restarting it without one would switch every Hosted Computer from its
      // Docker Workspace to the host directory while the same records still
      // name the volume; keep the worker-backed Space and report the outage.
      log("the local Supervisor could not register the Space:", error.message);
      reportSupervisorRegistrationFailed();
    }
  }
  log(`the Space is ready at ${started.listening}`);
  const origin = await discoverOrigin(started.listening);
  log(`the browser origin is ${origin}`);
  localOrigin = origin;
  localListening = started.listening;
  localUrl = startupUrl(started, origin);
  if (useLocalComputer) watchForLocalLogin(origin);
  markLocalServiceStarted();
  return localUrl;
}

/** A stopped Local Space must be started again after an aborted install. */
function recoverLocalSpaceAfterAbortedInstall() {
  const pendingCleanup = cleanupTask;
  invalidateCleanup();
  void stopController(computerController(selection.LOCAL_KEY));
  localUrl = null;
  localOrigin = null;
  localListening = null;
  const entry = spaces.get(selection.LOCAL_KEY);
  if (entry) {
    spaces.delete(selection.LOCAL_KEY);
    entry.view.webContents.close();
  }
  if (activeKey === selection.LOCAL_KEY) {
    activeKey = null;
    if (mainWindow) showLauncher();
    else installMenu();
  }
  if (localRecoveryTask === null && pendingCleanup !== null) {
    const recovery = pendingCleanup.then(() => {}, () => {}).finally(() => {
      if (localRecoveryTask === recovery) localRecoveryTask = null;
      resumeComputerControllers();
    });
    localRecoveryTask = recovery;
  } else {
    resumeComputerControllers();
  }
}

/**
 * Starts the Local Computer again for a Local Space that already runs.
 *
 * The consent was recorded when the User chose it, so returning to this Space
 * only resumes what that choice asked for; it never asks again and never
 * forgets the answer.
 */
function resumeLocalComputer() {
  const controller = computerController(selection.LOCAL_KEY);
  if (!localComputerWanted() || controller.watcher || controller.daemon) return;
  if (!localOrigin || !localListening) return;
  watchForLocalLogin(localOrigin);
}

/** Shows one deployment root outside the saved Space list and view cap. */
async function openRoot(value, url = `${value}/`, returnKey = null) {
  if (!mainWindow) throw new Error("the desktop window is not open");
  const root = selection.normalizedRoot(value);
  if (root === null) throw new Error("this Space has no deployment root");
  let target;
  try {
    target = new URL(url);
  } catch {
    throw new Error("the deployment root address is not valid");
  }
  if (target.origin !== root || target.username || target.password) {
    throw new Error("the deployment root address is not allowed");
  }
  if (returnKey !== null && selection.hostedRootFor(returnKey) !== root) {
    throw new Error("the return Space belongs to another deployment");
  }
  rememberRoot(root);
  if (!rootView || rootOrigin !== root || rootView.webContents.isDestroyed()) {
    if (rootView) rootView.webContents.close();
    rootView = createView(`${root}/`, null, "root");
    rootOrigin = root;
  }
  rootReturnKey = returnKey;
  rootActive = true;
  activeKey = null;
  attach(rootView);
  applyWindowTitle();
  installMenu();
  try {
    await rootView.webContents.loadURL(target.href);
  } catch (error) {
    // The root client canonicalizes its login URL with history.replaceState
    // while the first document is still loading. Electron reports that
    // same-document navigation as an aborted load, not a failed root view.
    if (error?.code !== "ERR_ABORTED") throw error;
  }
  maybeCapture();
}

/** Consumes a validated root handoff in its Space, keeping the code out of the model. */
async function openRootHandoff(handoff) {
  await showSpace(handoff.key, handoff.url, true);
}

/** The native menu's way back from Your Spaces to the Space that opened it. */
async function returnToRootSpace() {
  if (rootReturnKey === null) return;
  await showSpace(rootReturnKey, null, true);
}

/** Shows the Space `key` names, loading it when no live view holds it. */
async function showSpace(key, handoffUrl = null, fromRoot = false) {
  if (!mainWindow) throw new Error("the desktop window is not open");
  const returningFromRoot = fromRoot || rootActive;
  const handoff = handoffUrl === null ? null : selection.rememberedRemoteUrl(handoffUrl);
  if (handoffUrl !== null && (handoff === null || selection.originKey(handoff) !== key)) {
    throw new Error("the Space handoff address is not allowed");
  }
  if (handoffUrl !== null && selection.hostedRootFor(key) === null) {
    throw new Error("the Space handoff has no deployment root");
  }
  const address =
    key === selection.LOCAL_KEY ? null : (handoff ?? selection.addressOf(model, key));
  if (key !== selection.LOCAL_KEY && address === null) {
    throw new Error("that Space is not in the saved list");
  }
  const url = key === selection.LOCAL_KEY ? await ensureLocalSpace(localComputerWanted()) : address;
  let entry = spaces.get(key);
  let fresh = false;
  if (!entry) {
    entry = {
      key,
      view: null,
      waiting: 0,
      lastUsed: 0,
      url: url ?? key,
      origin: selection.originKey(url ?? key),
      online: true,
    };
    entry.view = createView(entry.url, entry);
    watchTitle(entry);
    spaces.set(key, entry);
    fresh = true;
  } else if (handoff !== null) {
    entry.url = handoff;
    entry.origin = key;
  }
  entry.lastUsed = Date.now();
  rootActive = false;
  activeKey = key;
  attach(entry.view);
  // A hidden Space may have reached the root sign-in while another Space was
  // on screen. Returning to it moves that sign-in into the independent root
  // view before the root can hand a code back.
  if (!fresh && handoff === null) {
    const current = entry.view.webContents.getURL();
    if (selection.canonicalRootLogin(entry.origin, current)) {
      writeModel({ ...model, last: entry.key });
      const root = selection.hostedRootFor(entry.origin);
      if (root !== null) {
        await openRoot(root, current, entry.key);
        return;
      }
    }
  }
  // A live view keeps the page it reached. Loading its address again would
  // revisit the invitation that page consumed, or drop what the User typed. A
  // Space whose last load failed is the exception: coming back is the retry.
  if (fresh || !entry.online || handoff !== null) {
    entry.loading = true;
    try {
      await entry.view.webContents.loadURL(
        handoffUrl ?? entry.url,
        handoffUrl === null ? undefined : { httpReferrer: `${selection.hostedRootFor(key)}/` },
      );
    } catch (error) {
      // The root redirect was prevented before the Space loaded it. The root
      // view owns the rest of that navigation now.
      if (!entry.rootRedirect) throw error;
    } finally {
      entry.loading = false;
    }
  }
  const rootRedirect = entry.rootRedirect;
  delete entry.rootRedirect;
  if (rootRedirect) {
    writeModel({ ...model, last: entry.key });
    const root = selection.hostedRootFor(entry.origin);
    if (root !== null) {
      await openRoot(root, rootRedirect, entry.key);
      return;
    }
  }
  evictBeyondCap();
  // Loading the page may have settled the address to the host the Space serves,
  // which moves the entry's key: the saved last choice follows the entry.
  writeModel(
    handoff === null ? { ...model, last: entry.key } : selection.withRemote(model, handoff),
  );
  if (key !== selection.LOCAL_KEY) log(`opened the remote Space at ${entry.key}`);
  applyWindowTitle();
  installMenu();
  pushAttention();
  maybeCapture();
  if (returningFromRoot) {
    rootReturnKey = null;
    refreshSpaceLists();
    void syncCatalog(true).then(() => refreshSpaceLists());
  }
}

function localComputerWanted() {
  return model.local?.localComputer === true;
}

function isolatedComputersWanted() {
  return model.local?.isolatedComputers === true;
}

/** Reads one Space's waiting count off the title it writes. */
function watchTitle(entry) {
  entry.view.webContents.on("page-title-updated", (event, title) => {
    event.preventDefault();
    const parsed = parseSpaceTitle(title);
    entry.waiting = parsed ? parsed.waiting : 0;
    if (activeKey === entry.key) applyWindowTitle();
    pushAttention();
    refreshPicker();
  });
}

function applyWindowTitle() {
  if (!mainWindow) return;
  if (rootActive) {
    mainWindow.setTitle("Your Spaces — Neha");
    return;
  }
  if (activeKey === LAUNCHER_KEY) {
    mainWindow.setTitle("Neha");
    return;
  }
  const entry = spaces.get(activeKey);
  const label = labelFor(activeKey);
  const waiting = entry?.waiting ?? 0;
  mainWindow.setTitle(
    label ? `${waiting > 0 ? `(${waiting}) ` : ""}${label} — Neha` : "Neha",
  );
}

/** Tells the active Space how much work waits in the others. */
function pushAttention() {
  const entry = spaces.get(activeKey);
  if (!entry || !entry.view || !mainWindow) return;
  let waiting = 0;
  for (const [key, other] of spaces) {
    if (key !== activeKey) waiting += other.waiting;
  }
  // The label rides along: a User who renames the Space on screen sees the chip
  // and the window title change without the page reloading.
  entry.view.webContents.send("desktop:space-attention", {
    waiting,
    label: labelFor(activeKey),
  });
}

function refreshPicker() {
  if (!pickerView || pickerView.webContents.isDestroyed()) return;
  pickerView.webContents.send("desktop:spaces-changed");
}

/** Tells every trusted list that its rows changed. */
function refreshSpaceLists() {
  refreshPicker();
  if (launcherView && !launcherView.webContents.isDestroyed()) {
    launcherView.webContents.send("desktop:spaces-changed");
  }
}

/** Update state belongs only to the two trusted `neha:` pages. */
function broadcastUpdaterState() {
  if (!desktopUpdater) return;
  const state = desktopUpdater.getState();
  for (const view of [launcherView, pickerView]) {
    if (view && !view.webContents.isDestroyed()) {
      view.webContents.send("updater:changed", state);
    }
  }
}

/** Drops the least recently used Space beyond the cap, never the active one. */
function evictBeyondCap() {
  while (spaces.size > MAX_RESIDENT) {
    const live = [...spaces.values()].map((entry) => ({
      key: entry.key,
      lastUsed: entry.lastUsed,
    }));
    const key = selection.evictionVictim(live, activeKey);
    if (key === null) return;
    const entry = spaces.get(key);
    if (!entry) return;
    log(`dropping the saved view for ${key}`);
    spaces.delete(key);
    entry.view.webContents.close();
  }
}

/**
 * Reads the Spaces the Account can open at each deployment root it already
 * knows, and folds them into this computer's list. A root without a session or
 * a reachable answer is left alone; the local list is still usable.
 */
let catalogSync = null;
let lastCatalogSync = 0;

/** One pass at a time; ordinary callers are throttled, root returns are not. */
function syncCatalog(force = false) {
  if (catalogSync !== null) {
    if (!force) return catalogSync;
    // A return from Your Spaces must read the catalog after any pass already in
    // flight, even when that pass started before the root session changed.
    catalogSync = catalogSync.then(() => startCatalogSync());
    return catalogSync;
  }
  if (!force && Date.now() - lastCatalogSync < 15_000) return Promise.resolve(false);
  return startCatalogSync();
}

function startCatalogSync() {
  lastCatalogSync = Date.now();
  const running = syncCatalogNow().finally(() => {
    if (catalogSync === running) catalogSync = null;
  });
  catalogSync = running;
  return catalogSync;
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
  for (const root of selection.catalogRoots(model)) {
    try {
      const response = await session.defaultSession.fetch(`${root}/api/host/spaces`, {
        redirect: "error",
        signal: AbortSignal.timeout(4_000),
      });
      if (!response.ok) continue;
      const declared = Number(response.headers.get("content-length") ?? "0");
      if (Number.isFinite(declared) && declared > 1_000_000) continue;
      const body = JSON.parse(await readLimited(response, 1_000_000));
      if (!Array.isArray(body?.spaces) || body.spaces.length > 100) continue;
      const before = new Set(model.remotes.map((entry) => selection.originKey(entry.url)));
      const merged = selection.mergeCatalog(model, root, body.spaces);
      const kept = new Set(merged.remotes.map((entry) => selection.originKey(entry.url)));
      const dropped = [...before].filter((key) => key !== null && !kept.has(key));
      // A Space the catalog dropped is cleaned up before its row leaves the
      // list. A cleanup that fails keeps the row, so the next pass finds the
      // Space again and retries instead of leaving its page and cookies behind.
      const pending = [];
      for (const key of dropped) {
        if (!(await dropCatalogSpace(key))) pending.push(key);
      }
      const next = selection.mergeCatalog(model, root, body.spaces, { keep: pending });
      const listChanged = JSON.stringify(next.remotes) !== JSON.stringify(model.remotes);
      if (JSON.stringify(next) === JSON.stringify(model)) continue;
      writeModel(next);
      changed ||= listChanged;
      if (dropped.length > pending.length) await showAfterDrop();
    } catch (error) {
      log(`could not read the Spaces at ${root}:`, error.message);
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
  const entry = spaces.get(key);
  const origin = entry?.origin ?? key;
  try {
    await forgetComputerController(key);
    if (!(await clearSpaceCookies(origin))) {
      throw new Error("its cookies could not be cleared");
    }
  } catch (error) {
    log("could not forget the Space the catalog dropped:", error.message);
    return false;
  }
  if (rootReturnKey === key) rootReturnKey = null;
  if (entry) {
    const wasActive = activeKey === entry.key;
    spaces.delete(entry.key);
    entry.view.webContents.close();
    if (wasActive) activeKey = null;
  }

  return true;
}

/** Shows the Space that follows a dropped one, when the dropped one was on screen. */
async function showAfterDrop() {
  if (activeKey !== null || rootActive || pickerOpen) return;
  const next = selection.nextAfterRemoval(model);
  try {
    if (next) await showSpace(next);
    else await showLauncher();
  } catch (error) {
    logLoadError("the next Space did not open", next, error);
    await showLauncher();
  }
  installMenu();
  applyWindowTitle();
  pushAttention();
}

/**
 * Stops one Space's controller and forgets the pairing it owns.
 *
 * The daemon stops first. Then the record under the Space's key goes only
 * when it is the one this controller's Space paired: a record that names
 * another Computer is another Space's and stays, so the removal is reported
 * as unfinished and can be tried again.
 */
async function forgetComputerController(key) {
  removingSpaces.add(key);
  const controller = computerController(key);
  try {
    await stopController(controller, { force: true, clearAutoStart: true });
    await forgetOwnedPairing(controller, key);
    computerControllers.delete(key);
  } finally {
    removingSpaces.delete(key);
  }
}

/** Forgets the pairing under `key` when it is the controller's own. */
async function forgetOwnedPairing(controller, key) {
  const record = findPairing(binaryPath(), controller.configFile, key);
  if (record === null) return;
  const own = pairingFor(controller);
  if (own === null || own.computer !== record.computer) {
    throw new Error("the saved Local Computer pairing under that Space is another Space's");
  }
  const changed = await removePairing(binaryPath(), controller.home, record.space_key, {
    computer: record.computer,
  });
  if (changed) return;
  // Another writer replaced the record between the read and the conditional
  // delete. It is not this controller's to take, so the Space's cleanup stays
  // unfinished and can be tried again instead of being reported as done.
  const now = findPairing(binaryPath(), controller.configFile, key);
  if (now === null) return;
  throw new Error("another process changed the saved Local Computer pairing; try again");
}

/**
 * Clears the cookies one Space holds, keeping the deployment root session.
 *
 * Resolves `false` when the cookie store could not be read or cleared.
 */
async function clearSpaceCookies(origin, onlyName = null) {
  try {
    const cookies = await session.defaultSession.cookies.get({ url: origin });
    for (const cookie of cookies) {
      if (onlyName === null && !selection.isSpaceCookie(cookie.name)) continue;
      if (onlyName !== null && cookie.name !== onlyName) continue;
      await session.defaultSession.cookies.remove(origin, cookie.name);
    }
    return true;
  } catch (error) {
    log("could not clear the Space's cookies:", error.message);
    return false;
  }
}

function spaceEntries() {
  const waiting = {};
  const online = {};
  for (const entry of spaces.values()) {
    waiting[entry.key] = entry.waiting;
    online[entry.key] = entry.online;
  }
  return {
    spaces: selection.spaceEntries(model, {
      activeKey,
      waiting,
      online,
      localLabel: "This computer",
      localHost: localOrigin ? new URL(localOrigin).host : "",
    }),
    last: model.last,
  };
}

// --------------------------------------------------------------- local computer ---

/** The controller for one Space key, created when the shell first needs it. */
function computerController(key) {
  let controller = computerControllers.get(key);
  if (!controller) {
    controller = {
      key,
      home: computerHome(),
      configFile: computerConfigFile(),
      // The Local Space keeps the path older releases gave it; a Hosted Space
      // gets a sibling root of its own, never a directory below the Local one.
      workspace: key === selection.LOCAL_KEY
        ? localComputerWorkspace()
        : hostedComputerWorkspace(key),
      daemon: undefined,
      pairing: undefined,
      watcher: undefined,
      connect: undefined,
      pairingRequest: null,
      driverState: undefined,
      phase: "offline",
      status: "Offline",
      stoppedFromMenu: false,
      autoStart: false,
      // Every explicit stop invalidates work captured by an older dialog,
      // pairing wait, or driver restart.
      generation: 0,
      restartRequested: false,
    };
    computerControllers.set(key, controller);
  }
  return controller;
}

/** The origin the controller's Space serves, or null before it is known. */
function spaceOriginFor(key) {
  if (key === selection.LOCAL_KEY) return localOrigin ?? null;
  const live = spaces.get(key)?.origin;
  if (typeof live === "string") return live;
  const saved = key === null ? null : selection.addressOf(model, key);
  return saved === null ? null : selection.originKey(saved);
}

/** The stable Space key a controller's pairing records use. */
function pairingKeyFor(controller) {
  const origin = spaceOriginFor(controller.key);
  if (origin !== null) return spaceKey(origin);
  // A Space the catalog dropped may no longer be in the model, but its key is
  // still the origin the shell saved and the pairing table names.
  return controller.key === selection.LOCAL_KEY
    ? null
    : spaceKey(controller.key);
}

/** The controller's own view of its pairing record, or null. */
function pairingFor(controller) {
  const origin = spaceOriginFor(controller.key);
  return origin === null ? null : findPairing(binaryPath(), controller.configFile, origin);
}

/** The Workspace a saved pairing already names, or the controller's own. */
function computerWorkspaceFor(controller) {
  const origin = spaceOriginFor(controller.key);
  const saved = origin === null ? null : pairingWorkspace(binaryPath(), controller.configFile, origin);
  return saved ?? controller.workspace;
}

function controllerDaemonLive(controller) {
  const child = controller.daemon;
  return Boolean(child && child.exitCode === null && child.signalCode === null);
}

function controllerBusy(controller) {
  return Boolean(
    controller.daemon ||
    controller.pairing ||
    controller.watcher ||
    controller.connect ||
    controller.pairingRequest,
  );
}

function controllerOnline(controller) {
  return (
    controller.status === "Online" ||
    controller.status === "Being watched remotely" ||
    controller.status === "Controlled remotely"
  );
}

/** The state the active Space's Local Computer menu item names. */
function activeComputerState() {
  const key = rootActive || activeKey === LAUNCHER_KEY ? null : activeKey;
  if (key === null || key === undefined) return null;
  if (removingSpaces.has(key)) return null;
  if (key !== selection.LOCAL_KEY && selection.addressOf(model, key) === null) return null;
  const controller = computerController(key);
  const pairable = key !== selection.LOCAL_KEY;
  const state = pairingState(controller);
  const paired = state.paired;
  const busy = controllerBusy(controller) || controller.phase === "pairing";
  return {
    key,
    label: labelFor(key),
    status: controller.phase === "pairing" ? "Pairing" : controller.status,
    canConnect: pairable && !paired && !busy && state.error === null,
    canStart: paired && !busy && (pairable || localComputerWanted()),
    canStop: busy,
  };
}

/** The highest-priority state across every Space, for the menu and the tray. */
function aggregateComputerStatus() {
  const controllers = [...computerControllers.values()];
  if (controllers.some((controller) => controller.status === "Controlled remotely")) {
    return "Controlled remotely";
  }
  if (controllers.some((controller) => controller.status === "Being watched remotely")) {
    return "Being watched remotely";
  }
  const online = controllers.filter(controllerOnline).length;
  if (online > 0) return online === 1 ? "Online" : `Online (${online} Spaces)`;
  if (controllers.some((controller) => controller.phase === "pairing")) return "Pairing";
  return "Offline";
}

function aggregateDriverState() {
  const states = [...computerControllers.values()].map((controller) => controller.driverState);
  if (states.includes("installing")) return "installing";
  if (states.includes("unavailable")) return "unavailable";
  if (states.includes("installed")) return "installed";
  return undefined;
}

function setControllerStatus(controller, status) {
  if (controller.status === status) return;
  controller.status = status;
  if (controller.phase !== "pairing") {
    controller.phase = status === "Offline" ? "offline" : "online";
  }
  installMenu();
}

/** Stops one controller's daemon, watcher, pairing child, and pairing request. */
function stopController(controller, { force = false, clearAutoStart = false } = {}) {
  controller.generation += 1;
  controller.restartRequested = false;
  if (controller.pairingRequest) {
    controller.pairingRequest.cancelled = true;
    controller.pairingRequest = null;
  }
  if (clearAutoStart) controller.autoStart = false;
  if (controller.connect) {
    controller.connect.cancelled = true;
    controller.connect.abort?.abort();
    controller.connect = undefined;
  }
  if (controller.watcher) {
    controller.watcher.abort();
    controller.watcher = undefined;
  }
  let pairingClosed = Promise.resolve();
  if (controller.pairing) {
    const child = controller.pairing;
    controller.pairing = undefined;
    pairingClosed = waitForChildClose(child);
    killTree(child);
  }
  // Keep the live status until that child closes. A failed termination leaves
  // the daemon visible and the Stop action available for a retry.
  const child = controller.daemon;
  const stopped = stopComputerDaemon(child, { force, log });
  if (mainWindow) installMenu();
  return Promise.all([stopped, pairingClosed]).then(async () => {
    // A child that exited before its "close" event still held this handle.
    // Clear it here so hasLocalServices() and quiesce() observe one state.
    if (controller.daemon === child) controller.daemon = undefined;
    controller.phase = "offline";
    controller.status = "Offline";
    installMenu();
  });
}

function stopAllLocalComputers({ force = false, clearAutoStart = false } = {}) {
  return Promise.all(
    [...computerControllers.values()].map((controller) =>
      stopController(controller, { force, clearAutoStart }),
    ),
  );
}

function stopLocalComputerFromMenu(key) {
  const controller = key === undefined ? null : computerControllers.get(key);
  if (!controller) return;
  const force = controller.stoppedFromMenu;
  controller.stoppedFromMenu = true;
  controller.autoStart = false;
  void stopController(controller, { force, clearAutoStart: true });
}

let stoppingAllFromMenu = false;

function stopAllLocalComputersFromMenu() {
  const force = stoppingAllFromMenu;
  stoppingAllFromMenu = true;
  for (const controller of computerControllers.values()) {
    controller.stoppedFromMenu = true;
    controller.autoStart = false;
  }
  void stopAllLocalComputers({ force, clearAutoStart: true });
}

/**
 * Makes sure the app control driver is installed for one controller.
 *
 * A pure Hosted Space user needs this too: pairing is the first time this
 * machine can be asked to control an application. Installs share one queue so
 * two Spaces cannot replace the same driver directory at once.
 */
function installDriver(controller) {
  if (controller.driverState === "installing") return;
  const retry = controller.driverState === "unavailable";
  controller.driverState = "installing";
  driverTasksRunning += 1;
  markLocalServiceStarted();
  installMenu();
  // A stopped session can still be cleaning its staging directory. Serialize
  // installs across sessions, without ever delaying pairing or the daemon.
  driverTask = driverTask.then(async () => {
    const manifest = app.isPackaged ? path.join(process.resourcesPath, MANIFEST)
      : path.join(REPO_ROOT, "eng", "agent-desktop", MANIFEST);
    try {
      const changed = await ensureAgentDesktop(computerHome(), manifest, { log });
      controller.driverState = "installed";
      // A daemon that was already running advertised its old capabilities.
      // Wait for that exact child to exit before starting its replacement.
      if ((changed || retry) && controllerDaemonLive(controller)) {
        restartControllerDaemon(controller);
      }
    } catch (error) {
      controller.driverState = "unavailable";
      log("could not install the app control driver:", error.message);
    }
    installMenu();
  }).finally(() => {
    driverTasksRunning -= 1;
  });
}

/** Restarts one daemon after its driver changed, without touching its consent. */
function restartControllerDaemon(controller) {
  if (controller.stoppedFromMenu || !controller.autoStart) return;
  const origin = spaceOriginFor(controller.key);
  if (origin === null) return;
  controller.restartRequested = true;
  if (!controllerDaemonLive(controller)) {
    controller.restartRequested = false;
    void startControllerDaemon(controller, origin).catch((error) => {
      log("the Local Computer could not restart:", error.message);
    });
    return;
  }
  void stopComputerDaemon(controller.daemon, { log });
}

function sessionCookieName(origin) {
  const url = new URL(origin);
  if (url.protocol !== "http:" || !/^neha-[^.]+\.localhost$/.test(url.hostname)) {
    throw new Error(`${origin} is not a local Space origin`);
  }
  return "neha_host";
}

function wait(ms, signal) {
  return new Promise((resolve, reject) => {
    if (signal.aborted) {
      reject(new Error("aborted"));
      return;
    }
    const onAbort = () => {
      clearTimeout(timer);
      reject(new Error("aborted"));
    };
    const timer = setTimeout(() => {
      signal.removeEventListener("abort", onAbort);
      resolve();
    }, ms);
    signal.addEventListener("abort", onAbort, { once: true });
  });
}

function watchForLocalLogin(origin) {
  const controller = computerController(selection.LOCAL_KEY);
  if (controller.watcher || controller.stoppedFromMenu) return;
  const cookieName = sessionCookieName(origin);
  const watcher = new AbortController();
  controller.watcher = watcher;
  markLocalServiceStarted();
  installDriver(controller);
  void (async () => {
    try {
      while (!watcher.signal.aborted) {
        const cookies = await session.defaultSession.cookies.get({ url: origin });
        const cookie = cookies.find((item) => item.name === cookieName && item.value);
        if (cookie) {
          if (watcher.signal.aborted) return;
          await startLocalComputer(controller, origin, cookie, watcher.signal);
          return;
        }
        await wait(500, watcher.signal);
      }
    } catch (error) {
      if (!watcher.signal.aborted) {
        log("the Local Computer could not start; Chat is still available:", error.message);
      }
    } finally {
      if (controller.watcher === watcher) controller.watcher = undefined;
      installMenu();
    }
  })();
}

async function requestTicket(origin, cookie, signal) {
  // The unified Local Host cookie is scoped to the browser host, while this
  // trusted main-process request connects to loopback while preserving that
  // Host. Send its token the way the CLI does, so no redirect can strip it.
  const response = await sendSpaceRequest(origin, {
    method: "POST",
    path: "/api/computer/ticket",
    headers: { authorization: `Bearer ${cookie.value}` },
    body: "",
    signal,
  });
  if (response.status < 200 || response.status >= 300) {
    throw new Error(`the Space did not issue a Local Computer ticket (${response.status})`);
  }
  const body = JSON.parse(response.body);
  if (typeof body?.ticket !== "string" || body.ticket.length === 0) {
    throw new Error("the Space returned no Local Computer ticket");
  }
  return body.ticket;
}

async function writeTicketFile(origin, ticket) {
  const file = ticketFileFor(origin) || path.join(computerHome(), "local-computer.ticket");
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, JSON.stringify({ ticket, url: origin }), { mode: 0o600 });
  try { fs.chmodSync(file, 0o600); } catch {}
  return file;
}

async function runPairing(controller, spaceUrl, ticketFile, signal) {
  if (signal.aborted) return false;
  fs.mkdirSync(computerHome(), { recursive: true });
  fs.mkdirSync(controller.workspace, { recursive: true });
  const args = [
    "computer",
    "pair",
    "--yes",
    "--space",
    spaceUrl,
    "--ticket-file",
    ticketFile,
    "--workspace",
    controller.workspace,
  ];
  const invocation = cliInvocation(binaryPath(), args);
  const child = spawn(invocation.command, invocation.args, {
    env: { ...computerEnv(), ...invocation.env },
    stdio: ["ignore", "pipe", "pipe"],
    windowsHide: true,
  });
  controller.pairing = child;
  markLocalServiceStarted();
  const abort = () => killTree(child);
  signal.addEventListener("abort", abort, { once: true });
  child.stdout.on("data", (chunk) => process.stdout.write(`[pair] ${chunk}`));
  child.stderr.on("data", (chunk) => {
    process.stderr.write(`[pair:err] ${chunk}`);
    desktopLog.scope("pair").error(String(chunk).trimEnd());
  });
  try {
    const code = await new Promise((resolve) => {
      child.once("error", () => resolve(1));
      child.once("exit", (value) => resolve(value ?? 1));
    });
    return !signal.aborted && code === 0;
  } finally {
    signal.removeEventListener("abort", abort);
    if (controller.pairing === child) controller.pairing = undefined;
  }
}

/**
 * Starts the Local Space's Local Computer after its session signs in.
 *
 * A pairing that belongs to this Local Space is refreshed to the origin this
 * restart serves before the daemon starts: the random port changes, the stable
 * `http://neha-<hash>.localhost` key does not. Only when no pairing exists is a
 * ticket requested and the CLI asked to pair; `startLocalComputer` never
 * trusts "the file is valid JSON" as proof that it names this Space.
 */
async function startLocalComputer(controller, origin, cookie, signal) {
  if (signal.aborted) return;
  let paired;
  try {
    paired = pairingFor(controller) !== null;
  } catch (error) {
    log("the saved Local Computer pairing is unreadable; not starting:", error.message);
    return;
  }
  if (paired) {
    const key = spaceKey(origin);
    if (key === null) return;
    try {
      await refreshPairing(binaryPath(), controller.home, key, origin);
    } catch (error) {
      log("the saved Local Computer pairing could not follow this start:", error.message);
      return;
    }
  } else {
    // An older shell paired this Local Space by its loopback port. Move that
    // record to the stable canonical key instead of pairing the Space twice.
    try {
      const migration = migrationCandidate(binaryPath(), controller.configFile, origin, controller.workspace);
      if (migration !== null) {
        paired = await migratePairing(binaryPath(), controller.home, migration);
        if (paired) log("moved the Local Computer pairing to this Space's stable address");
      }
    } catch (error) {
      log("the old Local Computer pairing could not be moved:", error.message);
    }
  }
  if (!paired) {
    // The ticket endpoint is a plain Node request: `*.localhost` resolves in
    // Chromium but not reliably in Node on Windows, so this one request keeps
    // using the loopback listener the Space printed. The pairing and daemon
    // still use the canonical `localOrigin`.
    const ticket = await requestTicket(localListening ?? origin, cookie, signal);
    if (signal.aborted) return;
    const file = await writeTicketFile(origin, origin, ticket);
    if (!(await runPairing(controller, origin, file, signal))) {
      if (!signal.aborted) log("the Local Computer could not pair; Chat is still available");
      return;
    }
    // The CLI is the writer: re-read its result before trusting the pairing.
    try {
      const saved = pairingFor(controller);
      if (saved === null) {
        log("the Local Computer pairing was not saved; Chat is still available");
        return;
      }
      paired = true;
    } catch (error) {
      log("the saved Local Computer pairing is unreadable after pairing:", error.message);
      return;
    }
  }
  if (signal.aborted) return;
  controller.stoppedFromMenu = false;
  void startControllerDaemon(controller, origin).catch((error) => {
    log("the Local Computer could not start:", error.message);
  });
}

/** Whether one Workspace would expose another Space's Bot folders to this one. */
function workspaceConflict(controller, workspace) {
  if (pathsOverlap(workspace, computerHome())) return true;
  let saved = [];
  try {
    saved = readPairings(binaryPath(), controller.configFile).spaces;
  } catch {
    // An unreadable table cannot prove the roots are disjoint.
    return true;
  }
  const key = pairingKeyFor(controller);
  for (const record of saved) {
    if (record.space_key === key) continue;
    if (pathsOverlap(workspace, record.workspace)) return true;
  }
  for (const other of computerControllers.values()) {
    if (other === controller) continue;
    if (pathsOverlap(workspace, computerWorkspaceFor(other))) return true;
  }
  return false;
}

/**
 * Starts one controller's daemon.
 *
 * The returned promise resolves on the child's `spawn` event and rejects when
 * the process could not start. The close handler is the only owner that clears
 * `controller.daemon`, so a driver-install restart can be requested without
 * racing an earlier listener that already dropped the handle.
 */
function startControllerDaemon(controller, spaceUrl) {
  const key = spaceKey(spaceUrl);
  if (key === null) {
    return Promise.reject(new Error("the Space address is not usable"));
  }
  let workspace;
  try {
    workspace = computerWorkspaceFor(controller);
  } catch (error) {
    return Promise.reject(error);
  }
  if (workspaceConflict(controller, workspace)) {
    return Promise.reject(new Error("its Workspace overlaps another Space's"));
  }
  fs.mkdirSync(workspace, { recursive: true });
  let child;
  try {
    const invocation = cliInvocation(binaryPath(), [
      "computer",
      "run",
      "--space",
      key,
      "--workspace",
      workspace,
    ]);
    child = spawn(invocation.command, invocation.args, {
      env: {
        ...computerEnv(),
        NEHA_DESKTOP_PID: String(process.pid),
        NEHA_DESKTOP_SPACE_URL: spaceUrl,
        NEHA_DESKTOP_STOP_ON_EOF: "1",
        NEHA_LOG_FORMAT: "json",
        NEHA_LOG: `${process.env.NEHA_LOG ?? "info"},${STATUS_TARGET}=debug`,
        ...invocation.env,
      },
      // Give the managed daemon its own Unix process group for forced teardown.
      detached: process.platform !== "win32",
      stdio: ["pipe", "pipe", "pipe"],
      windowsHide: true,
    });
  } catch (error) {
    return Promise.reject(error);
  }
  controller.daemon = child;
  controller.phase = "starting";
  controller.status = "Offline";
  controller.autoStart = true;
  stoppingAllFromMenu = false;
  markLocalServiceStarted();
  let settled = false;
  let started = false;
  let resolve;
  let reject;
  const settle = (error, value) => {
    if (settled) return;
    settled = true;
    if (error) reject(error);
    else resolve(value);
  };
  const promise = new Promise((resolvePromise, rejectPromise) => {
    resolve = resolvePromise;
    reject = rejectPromise;
  });
  child.stdin.on("error", (error) => log("the Local Computer stop pipe failed:", error.message));
  child.stdout.on("data", (chunk) => process.stdout.write(`[computer] ${chunk}`));
  readline.createInterface({ input: child.stderr }).on("line", (line) => {
    process.stderr.write(`[computer:err] ${line}\n`);
    desktopLog.scope("computer").error(line);
    if (controller.daemon !== child) return;
    const status = localComputerStatus(line);
    if (status) setControllerStatus(controller, status);
  });
  const released = () => {
    if (controller.daemon !== child) return false;
    controller.daemon = undefined;
    controller.phase = "offline";
    controller.status = "Offline";
    installMenu();
    return true;
  };
  child.once("spawn", () => {
    started = true;
    resolve(child);
  });
  child.once("error", (error) => {
    log("the Local Computer failed:", error.message);
    controller.restartRequested = false;
    // A failed spawn sends only "error", with no pid and no "close".
    released();
    reject(error);
  });
  child.once("close", (code, signal) => {
    released();
    if (!started) reject(new Error(`the Local Computer exited before it started (${code ?? signal})`));
    log(`the Local Computer for ${labelFor(controller.key)} exited (${code ?? signal})`);
    if (
      controller.restartRequested &&
      controller.autoStart &&
      !controller.stoppedFromMenu &&
      computerControllers.get(controller.key) === controller
    ) {
      controller.restartRequested = false;
      const origin = spaceOriginFor(controller.key);
      if (origin !== null) {
        void startControllerDaemon(controller, origin).catch((restartError) => {
          log("the Local Computer could not restart:", restartError.message);
        });
      }
    }
  });
  installMenu();
  log(`started the Local Computer for ${labelFor(controller.key)} at ${workspace}`);
  return promise;
}

/** Fire-and-forget start for menu actions that do not own a transaction. */
function runLocalComputer(controller, spaceUrl) {
  void startControllerDaemon(controller, spaceUrl).catch((error) => {
    log("the Local Computer could not start:", error.message);
  });
}

/**
 * Pairs this machine with one Hosted Space through a pairing code.
 *
 * The renderer or the native menu asks for this; neither may name a Space. The
 * main process derives the Space from the sender (or the active Space), shows
 * the native consent dialog before any request leaves the machine, and keeps
 * the generated token and polling secret to itself. Only the one-use code goes
 * back to the Space page, which approves it through its signed-in session.
 */
/** Whether this controller's pairing table is readable and paired. */
function pairingState(controller) {
  try {
    return { paired: pairingFor(controller) !== null, error: null };
  } catch (error) {
    return { paired: false, error };
  }
}

/** Whether work captured before an await still owns this controller. */
function requestIsLive(request) {
  return (
    !request.cancelled &&
    computerControllers.get(request.key) === request.controller &&
    request.controller.generation === request.generation &&
    spaceOriginFor(request.key) === request.origin
  );
}

function sessionIsLive(session) {
  const controller = session.controller;
  return (
    requestIsLive(session.request) &&
    controller.connect === session &&
    controller.generation === session.generation
  );
}

/** Tells the Space page the shell's terminal pairing state. */
function emitComputerState(controller, phase, message = null) {
  const view = spaces.get(controller.key)?.view;
  if (!view || view.webContents.isDestroyed()) return;
  view.webContents.send("desktop:local-computer-state", {
    phase,
    ...(message === null ? {} : { message }),
  });
}

function stalePairing() {
  const error = new Error("the pairing was cancelled");
  error.code = "PAIRING_ABORTED";
  return error;
}

/**
 * Ends a pairing the User stopped.
 *
 * Stop, Remove, and a changed Space origin all cancel a wait the page is
 * already showing, so the page hears a terminal state here as it does for a
 * failure: otherwise its button stays on Connecting with nothing left to
 * report.
 */
function pairingCancelled(controller) {
  emitComputerState(controller, "cancelled");
  return { ok: false, cancelled: true };
}

async function connectLocalComputer(key) {
  if (key === null || key === undefined) {
    return { ok: false, message: "this page is not a Space" };
  }
  if (key === selection.LOCAL_KEY) {
    return {
      ok: false,
      message: "This computer's Local Space pairs from the launcher, not from this button.",
    };
  }
  const controller = computerController(key);
  const origin = spaceOriginFor(key);
  if (origin === null) return { ok: false, message: "that Space has no address" };
  const state = pairingState(controller);
  if (state.error) return { ok: false, message: "this computer's saved pairings are unreadable" };
  if (state.paired) {
    return { ok: false, message: "this computer is already paired with that Space" };
  }
  if (controller.connect || controller.pairingRequest) {
    return { ok: false, message: "this computer is already connecting to a Space" };
  }
  const request = {
    key,
    controller,
    origin,
    generation: controller.generation,
    cancelled: false,
  };
  controller.pairingRequest = request;
  const workspace = controller.workspace;
  const answer = await showMessageDialog({
    type: "question",
    buttons: ["Cancel", "Connect this computer"],
    defaultId: 0,
    cancelId: 0,
    noLink: true,
    message: "Connect this computer to this Space?",
    detail: [
      `Space: ${origin}`,
      `Workspace: ${workspace}`,
      "",
      "Neha will run a Local Computer here. Bots in this Space can use this machine only when you allow them.",
      "You can stop it at any time from the Local Computer menu or the menu bar.",
    ].join("\n"),
  });
  if (!requestIsLive(request)) {
    if (controller.pairingRequest === request) controller.pairingRequest = null;
    return { ok: false, cancelled: true };
  }
  if (answer.response !== 1) {
    request.cancelled = true;
    if (controller.pairingRequest === request) controller.pairingRequest = null;
    return { ok: false, cancelled: true };
  }
  try {
    const started = await beginLocalComputerPairing(controller, origin, request);
    return { ok: true, code: started.code, expiresIn: started.expiresIn };
  } catch (error) {
    if (error?.code === "PAIRING_ABORTED") return { ok: false, cancelled: true };
    emitComputerState(controller, "failed");
    return { ok: false, message: "this computer could not be paired" };
  } finally {
    if (controller.pairingRequest === request) controller.pairingRequest = null;
  }
}

/** Starts the pairing request and resolves once the code exists. */
async function beginLocalComputerPairing(controller, origin, request) {
  const key = spaceKey(origin);
  if (key === null) throw new Error("the Space address is not usable");
  const workspace = controller.workspace;
  fs.mkdirSync(workspace, { recursive: true, mode: 0o700 });
  if (!requestIsLive(request)) throw stalePairing();
  if (workspaceConflict(controller, workspace)) {
    throw new Error("this Space's Workspace would overlap another Space's");
  }
  controller.stoppedFromMenu = false;
  controller.phase = "pairing";
  controller.status = "Offline";
  const session = {
    controller,
    request,
    origin,
    generation: controller.generation,
    spaceKey: key,
    workspace,
    token: randomSecret(),
    pollSecret: randomSecret(),
    device: null,
    expiresIn: 900,
    interval: 2,
    cancelled: false,
    abort: new AbortController(),
  };
  // Cleanup waits for this promise, so it must exist before the first request:
  // a Stop during the initial POST would otherwise look like a stuck service.
  let settled = false;
  session.done = new Promise((resolve) => {
    session.settle = () => {
      if (settled) return;
      settled = true;
      pairingSessions.delete(session);
      resolve();
    };
  });
  controller.connect = session;
  pairingSessions.add(session);
  installDriver(controller);
  installMenu();
  let started;
  try {
    started = await startRemotePairing(origin, {
      machine: machineName(),
      workspace,
      token: session.token,
      pollSecret: session.pollSecret,
      fetchImpl: fetch,
      signal: session.abort.signal,
    });
  } catch (error) {
    // Snapshot before this catch clears the handle: `sessionIsLive` compares
    // `controller.connect` with the session, so it turns false as soon as the
    // handle is gone and would misread every error as a cancellation.
    const stopped = session.cancelled || !sessionIsLive(session);
    session.settle();
    if (controller.connect === session) controller.connect = undefined;
    controller.phase = "offline";
    installMenu();
    // A User's Stop aborts this request; the page must hear the cancellable
    // terminal state, not a failure. A request that timed out is a failure.
    if (stopped) throw stalePairing();
    throw error;
  }
  if (!sessionIsLive(session)) {
    session.cancelled = true;
    session.abort.abort();
    session.settle();
    if (controller.connect === session) controller.connect = undefined;
    controller.phase = "offline";
    installMenu();
    throw stalePairing();
  }
  session.device = started.device;
  session.expiresIn = started.expiresIn;
  session.interval = started.interval;
  session.expiresAt = Date.now() + started.expiresIn * 1000;
  void waitForLocalComputerApproval(session).catch(() => {}).finally(() => {
    if (controller.connect === session) controller.connect = undefined;
    if (controller.phase === "pairing") controller.phase = "offline";
    installMenu();
    session.settle();
  });
  // The approval is a background fact of the shell, not the answer to the IPC
  // call: the page needs the code at once to send its `computer_add`.
  void session.done.catch(() => {});
  return started;
}

/** Polls until a signed-in Space page approves the code, or the code expires. */
async function waitForLocalComputerApproval(session) {
  const { controller } = session;
  let failures = 0;
  while (sessionIsLive(session) && Date.now() < session.expiresAt) {
    try {
      const answer = await pollRemotePairing(session.origin, session.device, session.pollSecret, {
        fetchImpl: fetch,
      });
      if (!sessionIsLive(session)) return pairingCancelled(controller);
      failures = 0;
      if (answer.state === "gone") break;
      if (answer.state === "approved") {
        try {
          await finishLocalComputerPairing(session, answer.computer);
          return { ok: true, computer: answer.computer };
        } catch (error) {
          if (error?.code === "PAIRING_ABORTED") return pairingCancelled(controller);
          emitComputerState(controller, "failed");
          return { ok: false, message: "this computer could not be connected" };
        }
      }
    } catch (error) {
      failures += 1;
      log("a pairing poll failed; retrying:", error.message);
    }
    const base = failures === 0 ? session.interval * 1000 : Math.min(1000 * 2 ** (failures - 1), 30_000);
    const remaining = session.expiresAt - Date.now();
    if (remaining <= 0) break;
    try {
      await wait(Math.min(base, remaining), session.abort.signal);
    } catch {
      return pairingCancelled(controller);
    }
  }
  if (sessionIsLive(session)) {
    controller.connect = undefined;
    controller.phase = "offline";
    installMenu();
    emitComputerState(controller, "failed");
    log("the Local Computer pairing did not finish");
    return { ok: false, message: "the pairing code expired before a User approved it" };
  }
  return pairingCancelled(controller);
}

/**
 * Saves the approved pairing, marks the Space, and starts its daemon.
 *
 * A failure after the table was written takes the record back. The rollback
 * names the key and the Computer this transaction wrote, never a key derived
 * from the Space's current origin: an origin that moved while the write
 * waited would otherwise name a sibling Space's pairing.
 */
async function finishLocalComputerPairing(session, computer) {
  const { controller } = session;
  if (!sessionIsLive(session)) throw stalePairing();
  const record = { spaceKey: session.spaceKey, computer };
  let saved = false;
  let marked = false;
  let child = null;
  try {
    await applyPairing(binaryPath(), controller.home, {
      space_key: record.spaceKey,
      space_url: session.origin,
      computer: record.computer,
      token: session.token,
      workspace: session.workspace,
    });
    saved = true;
    if (!sessionIsLive(session)) throw stalePairing();
    // A model write that fails leaves the previous list in memory, so there
    // is no flag to restore and the record is still rolled back below.
    writeModel(selection.setRemoteLocalComputer(model, controller.key, true));
    marked = true;
    if (!sessionIsLive(session)) throw stalePairing();
    controller.phase = "starting";
    controller.status = "Offline";
    installMenu();
    child = await startControllerDaemon(controller, session.origin);
    if (!sessionIsLive(session)) throw stalePairing();
    emitComputerState(controller, "connected");
    log(`paired this computer with ${session.origin}`);
    return child;
  } catch (error) {
    if (child !== null) {
      if (controller.daemon === child) controller.daemon = undefined;
      void stopComputerDaemon(child, { force: true, log });
    }
    if (marked) {
      try {
        writeModel(selection.setRemoteLocalComputer(model, controller.key, false));
      } catch (writeError) {
        log("could not restore the saved Space after a failed pairing:", writeError.message);
      }
    }
    if (saved) {
      try {
        await removePairing(binaryPath(), controller.home, record.spaceKey, {
          computer: record.computer,
        });
      } catch (removeError) {
        log("could not roll back the Local Computer pairing:", removeError.message);
      }
    }
    controller.phase = "offline";
    controller.status = "Offline";
    controller.autoStart = false;
    installMenu();
    throw error;
  }
}

/** Starts one paired controller again, without passing a Consent dialog. */
function startLocalComputerFromMenu(key) {
  if (key === selection.LOCAL_KEY) {
    const controller = computerController(key);
    controller.stoppedFromMenu = false;
    controller.autoStart = true;
    resumeLocalComputer();
    return;
  }
  const controller = key === undefined ? null : computerController(key);
  if (!controller) return;
  const origin = spaceOriginFor(controller.key);
  const state = pairingState(controller);
  if (origin === null || !state.paired || state.error !== null) return;
  controller.stoppedFromMenu = false;
  controller.autoStart = true;
  runLocalComputer(controller, origin);
}

/** Sends the code from a menu-triggered pairing to the Space page it belongs to. */
function connectLocalComputerFromMenu() {
  const active = activeComputerState();
  if (!active || !active.canConnect) return;
  void connectLocalComputer(active.key).then((result) => {
    if (!result.ok) {
      if (!result.cancelled) {
        dialog.showErrorBox(
          "Neha could not connect this computer",
          logs.redactText(result.message || "The pairing did not start."),
        );
      }
      return;
    }
    const view = spaces.get(active.key)?.view;
    if (view && !view.webContents.isDestroyed()) {
      view.webContents.send("desktop:local-computer-code", { code: result.code });
    }
  }).catch((error) => {
    dialog.showErrorBox(
      "Neha could not connect this computer",
      logs.redactText(error?.message || String(error)),
    );
  });
}

/** Restarts every daemon an aborted update stopped. */
function resumeComputerControllers() {
  for (const controller of computerControllers.values()) {
    if (controller.key === selection.LOCAL_KEY) continue;
    if (!controller.autoStart || controller.stoppedFromMenu || controllerBusy(controller)) continue;
    const origin = spaceOriginFor(controller.key);
    const state = pairingState(controller);
    if (origin === null || !state.paired || state.error !== null) continue;
    runLocalComputer(controller, origin);
  }
}

/// Shows the same local-start failure in the window and the log tail, whether
/// the start came from the chooser or from a saved local choice.
function showLocalStartFailure(error) {
  const tail = logs.tail(app);
  dialog.showErrorBox(
    "Neha could not start",
    logs.redactText(
      [
        error?.message || String(error),
        "",
        `Logs: ${logs.logFile(app)}`,
        tail ? `\n${tail}` : "",
      ]
        .filter(Boolean)
        .join("\n"),
    ),
  );
}

// -------------------------------------------------------------------- choices ---

async function openLocalSpace(useLocalComputer, useIsolatedComputers = false) {
  // Returning to a Local Space that already runs keeps its daemon and the
  // consent the User gave for it; only a fresh start picks the choice again.
  const fresh = localUrl === null;
  if (fresh) {
    void stopController(computerController(selection.LOCAL_KEY));
    writeModel(selection.withLocal(model, {
      localComputer: useLocalComputer,
      isolatedComputers: useIsolatedComputers,
    }));
  }
  await showSpace(selection.LOCAL_KEY);
  if (!fresh) resumeLocalComputer();
  log(`opened the local Space at ${localOrigin}`);
}

async function addRemoteSpace(input) {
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
  if (selection.isRootEntryPath(location.pathname)) {
    try {
      const info = await sendSpaceRequest(key, {
        method: "GET",
        path: "/api/host/config",
        headers: { accept: "application/json" },
        timeout: 5_000,
      });
      if (info.status >= 200 && info.status < 300) {
        const config = JSON.parse(info.body);
        if (config?.address_mode === "subdomain") {
          await openRoot(key, location.href);
          return;
        }
      }
    } catch (error) {
      log("the deployment root could not be read:", error.message);
    }
  }
  // Do not follow a redirect here: the Space may redirect to its browser host
  // (`*.localhost`), which Node cannot resolve on Windows. Chromium resolves it
  // when the window loads the address.
  const response = await probe(key);
  if (!(response.status >= 200 && response.status < 400)) {
    throw new Error(`the Space did not answer (${response.status})`);
  }
  writeModel(selection.withRemote(model, normalized));
  await showSpace(key);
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
  if (selection.addressOf(model, key) === null) {
    return { ok: false, message: "that Space is not saved here" };
  }
  if (rootReturnKey === key) rootReturnKey = null;
  // Removing a Space stops the Local Computer it started and forgets that one
  // pairing. Every other Space's daemon and pairing stay exactly as they were.
  try {
    await forgetComputerController(key);
  } catch (error) {
    log("could not forget the Space's Local Computer pairing:", error.message);
    return {
      ok: false,
      message: "that Space's Local Computer could not be cleaned up; try again",
    };
  }
  const entry = spaces.get(key);
  // The session lives on the page the Space served, which is not always the
  // address the User typed: a loopback address redirects to the Space's own
  // host, and that host holds the cookie.
  const origin = entry?.origin ?? key;
  // Cookies are scoped by hostname, not port or scheme. When another saved
  // view on the same hostname exists, a cookie seen for this origin may belong
  // to it; forget this row without touching any credential.
  const ambiguous = selection.hasOtherViewOnHost(
    [...spaces.values(), ...selection.savedViews(model, localOrigin)],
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
        const info = await sendSpaceRequest(origin, {
          method: "GET",
          path: "/api/host/config",
          headers: { accept: "application/json" },
          timeout: 5_000,
        });
        if (info.status >= 200 && info.status < 300) {
          const config = JSON.parse(info.body);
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
    }
  } catch (error) {
    log("the Space did not confirm the sign-out:", error.message);
  }
  if (cookieName !== null) await clearSpaceCookies(origin, cookieName);
  if (hostCookieName !== null) await clearSpaceCookies(origin, hostCookieName);
  if (entry) {
    const wasActive = activeKey === entry.key;
    spaces.delete(entry.key);
    entry.view.webContents.close();
    if (wasActive) activeKey = null;
  }
  writeModel(selection.withoutRemote(model, key));
  // Forgetting the Space is done here; showing the next one is not part of it,
  // so a Space that cannot be reached leaves the removal reported as it is.
  if (activeKey === null && !rootActive) {
    const next = selection.nextAfterRemoval(model);
    try {
      if (next) await showSpace(next);
      else await showLauncher();
    } catch (error) {
      logLoadError("the next Space did not open", next, error);
      await showLauncher();
    }
  }
  applyWindowTitle();
  installMenu();
  pushAttention();
  refreshPicker();
  return { ok: true };
}

function renameSpace(key, label) {
  if (key === selection.LOCAL_KEY) return { ok: false, message: "the Local Space has no name" };
  writeModel(selection.rename(model, key, label));
  if (activeKey === key) {
    applyWindowTitle();
    // The chip and the page's title read the label the shell holds, so the page
    // hears the new one instead of asking for a reload.
    pushAttention();
  }
  installMenu();
  refreshPicker();
  return { ok: true };
}

async function openSavedSpace() {
  // The one read of the saved list; the menu and the picker read it from here.
  model = readModel();
  const key = selection.nextAfterRemoval(model);
  if (key === null) {
    await showLauncher();
    return;
  }
  try {
    await showSpace(key);
  } catch (error) {
    logLoadError("the saved Space could not open", key, error);
    if (key === selection.LOCAL_KEY) showLocalStartFailure(error);
    await showLauncher();
  }
}

// --------------------------------------------------------------------- picker ---

async function openPicker(anchor) {
  if (!mainWindow) return;
  if (!pickerView) {
    pickerView = createView(SPACES_URL);
    // The panel floats over the Space's page; everything around it is the page
    // underneath.
    pickerView.setBackgroundColor("#00000000");
    pickerView.webContents.on("did-finish-load", () => refreshPicker());
  }
  pickerAnchor = anchor ?? null;
  pickerOpen = true;
  const base = activeView() ?? launcherView;
  if (base) attach(base);
  else if (mainWindow) mainWindow.contentView.addChildView(pickerView);
  await pickerView.webContents.loadURL(SPACES_URL);
  layout();
  pickerView.webContents.focus();
}

function closePicker() {
  if (!pickerOpen) return;
  pickerOpen = false;
  pickerAnchor = null;
  removeView(pickerView);
  const active = activeView();
  if (active) {
    active.webContents.focus();
    return;
  }
  const next = selection.nextAfterRemoval(model);
  if (next) void showSpace(next).catch((error) => logLoadError("cannot open that Space", next, error));
  else void showLauncher();
}

// ----------------------------------------------------------------------- menu ---

function desktopUpdateMenuItems() {
  const state = desktopUpdater?.getState();
  const version = state?.currentVersion ?? app.getVersion?.() ?? "0.0.0";
  const current = { label: `Neha v${version}`, enabled: false };
  if (!state) return [current, { label: "Check for Updates…", enabled: false }];

  let label = "Check for Updates…";
  let enabled = true;
  let click = () => void checkForUpdateFromMenu();
  if (state.status === "checking") {
    label = "Checking for Updates…";
    enabled = false;
  } else if (state.status === "downloading") {
    label = `Downloading v${state.availableVersion} (${Math.round(state.progress)}%)…`;
    enabled = false;
  } else if (state.status === "ready") {
    label = `Restart to Update to v${state.availableVersion}…`;
    click = () => void installUpdateFromMenu();
  } else if (state.status === "installing") {
    label = "Installing Update…";
    enabled = false;
  }
  return [current, { label, enabled, click }];
}

function desktopUpdateAvailableMenu() {
  const state = desktopUpdater?.getState();
  if (state?.status !== "ready" || state.availableVersion === state.dismissedVersion) return [];
  return [{
    label: "Update Available",
    submenu: [
      {
        label: `Restart to Update to v${state.availableVersion}`,
        click: () => void installUpdateFromMenu(),
      },
      { label: "Release Notes", click: () => void openReleaseNotesFromMenu() },
      { label: "Not now", click: () => desktopUpdater.dismiss() },
    ],
  }];
}

function showMessageDialog(options) {
  if (quitting) {
    return Promise.resolve({ response: options.cancelId ?? -1, checkboxChecked: false });
  }
  if (mainWindow && !mainWindow.isDestroyed()) {
    showMainWindow();
    return dialog.showMessageBox(mainWindow, options);
  }
  return dialog.showMessageBox(options);
}

async function checkForUpdateFromMenu() {
  if (!desktopUpdater) return;
  const result = await desktopUpdater.check({ manual: true });
  if (result.supported === false) {
    const answer = await showMessageDialog({
      type: "info",
      buttons: ["View Releases", "Cancel"],
      defaultId: 1,
      cancelId: 1,
      message: result.message,
      detail: "Official Neha releases are available on GitHub.",
    });
    if (answer.response === 0) await openReleaseNotesFromMenu();
  } else if (result.ok && result.status === "upToDate") {
    await showMessageDialog({
      type: "info",
      buttons: ["OK"],
      message: "Neha is up to date.",
    });
  } else if (!result.ok && result.error) {
    dialog.showErrorBox("Neha update failed", result.error);
  }
}

async function openReleaseNotesFromMenu() {
  if (!desktopUpdater) return;
  try {
    await desktopUpdater.openReleaseNotes();
  } catch (error) {
    dialog.showErrorBox("Release notes could not be opened", error?.message || String(error));
  }
}

async function installUpdateFromMenu() {
  if (!desktopUpdater || confirmingInstall) return;
  const first = await desktopUpdater.install();
  if (!first.confirmationRequired) {
    if (!first.ok && first.error) dialog.showErrorBox("Neha update failed", first.error);
    return;
  }
  confirmingInstall = true;
  try {
    const state = desktopUpdater.getState();
    const answer = await showMessageDialog({
      type: "question",
      buttons: ["Cancel", "Restart to Update"],
      defaultId: 0,
      cancelId: 0,
      message: `Restart Neha to install v${state.availableVersion}?`,
      detail: first.remoteSession
        ? "The Local Space and Local Computer will stop temporarily. The current remote viewing or control session will disconnect."
        : "The Local Space and Local Computer will stop temporarily.",
    });
    if (answer.response !== 1) return;
    const result = await desktopUpdater.install({ confirmed: true });
    if (!result.ok && result.error) dialog.showErrorBox("Neha update failed", result.error);
  } finally {
    confirmingInstall = false;
  }
}

function installMenu() {
  const spaceItems = model.remotes.map((entry) => {
    const key = selection.originKey(entry.url);
    const known = spaces.get(key);
    return {
      label: `${labelFor(key)}${known?.waiting ? ` (${known.waiting})` : ""}`,
      type: "radio",
      checked: activeKey === key,
      click: () => {
        showMainWindow();
        void showSpace(key).catch((error) => logLoadError("cannot open that Space", key, error));
      },
    };
  });
  if (model.local) {
    spaceItems.unshift({
      label: "This computer",
      type: "radio",
      checked: activeKey === selection.LOCAL_KEY,
      click: () => {
        showMainWindow();
        void openLocalSpace(localComputerWanted(), isolatedComputersWanted()).catch((error) => {
          showLocalStartFailure(error);
          void showLauncher();
        });
      },
    });
  }
  let rootItem = null;
  if (rootActive && rootReturnKey !== null) {
    rootItem = {
      label: `Back to ${labelFor(rootReturnKey)}`,
      click: () => {
        showMainWindow();
        void returnToRootSpace().catch((error) =>
          logLoadError("cannot return to the Space", rootReturnKey, error),
        );
      },
    };
  } else if (!rootActive && activeKey !== null && activeKey !== LAUNCHER_KEY) {
    const root = selection.hostedRootFor(activeKey);
    if (root !== null) {
      rootItem = {
        label: "Your Spaces",
        click: () => {
          showMainWindow();
          void openRoot(root, `${root}/`, activeKey).catch((error) =>
            logLoadError("cannot open Your Spaces", root, error),
          );
        },
      };
    }
  }
  const active = activeComputerState();
  const stops = [...computerControllers.values()]
    .filter((controller) => controllerBusy(controller) || controller.phase === "pairing")
    .map((controller) => ({
      key: controller.key,
      label: labelFor(controller.key),
      enabled: true,
      click: () => stopLocalComputerFromMenu(controller.key),
    }));
  const computerStatus = aggregateComputerStatus();
  const template = buildMenuTemplate({
    platform: process.platform,
    quitOnClose: model.quitOnClose,
    driverState: aggregateDriverState(),
    driverLabels: DRIVER_LABEL,
    rootItem,
    spaceItems,
    computerStatus,
    activeComputer: active,
    computerStops: stops,
    canStopAllComputers: stops.length > 1,
    showComputerSummary: computerControllers.size > 1,
    updateItems: desktopUpdateMenuItems(),
    updateAvailableItems: desktopUpdateAvailableMenu(),
    onOpenSpaces: () => {
      showMainWindow();
      void openPicker(null);
    },
    onAddSpace: () => {
      showMainWindow();
      void showLauncher();
    },
    onOpenLogsFolder: () => void shell.openPath(path.dirname(logs.logFile(app))),
    onConnectLocalComputer: connectLocalComputerFromMenu,
    onStartLocalComputer: () => {
      if (active) startLocalComputerFromMenu(active.key);
    },
    onStopLocalComputer: () => {
      if (active) stopLocalComputerFromMenu(active.key);
    },
    onStopAllLocalComputers: stopAllLocalComputersFromMenu,
    onRetryDriver: retryDriverInstallation,
    onQuitOnClose: (checked) => {
      writeModel(selection.setQuitOnClose(model, checked));
      installMenu();
    },
  });
  Menu.setApplicationMenu(Menu.buildFromTemplate(template));
  tray?.update({
    status: computerStatus,
    canStopComputer: stops.length > 0,
    spaces: stops,
    stopAll: stopAllLocalComputersFromMenu,
  });
}

/** The menu's retry reads the spaces this shell knows, not a stale singleton. */
function retryDriverInstallation() {
  const controllers = [...computerControllers.values()];
  if (controllers.length === 0) {
    const key = activeComputerState()?.key;
    if (key !== null && key !== undefined) installDriver(computerController(key));
    return;
  }
  for (const controller of controllers) installDriver(controller);
}

function installTray() {
  if (tray) return;
  tray = createTray({
    Tray,
    Menu,
    platform: process.platform,
    capture: process.env.NEHA_DESKTOP_CAPTURE,
    iconPath: app.isPackaged
      ? path.join(process.resourcesPath, "trayTemplate.png")
      : path.join(REPO_ROOT, "apps", "desktop", "build", "trayTemplate.png"),
    status: aggregateComputerStatus(),
    canStopComputer: [...computerControllers.values()].some(controllerBusy),
    show: showMainWindow,
    stop: () => {
      const active = activeComputerState();
      if (active) stopLocalComputerFromMenu(active.key);
    },
    stopAll: stopAllLocalComputersFromMenu,
    quit: () => app.quit(),
  });
}

// ------------------------------------------------------------------------ ipc ---

/** The Space key a webContents belongs to, or null when it is not one of ours. */
function keyOf(sender) {
  for (const entry of spaces.values()) {
    if (entry.view.webContents === sender) return entry.key;
  }
  return null;
}

/** The deployment root a sender's saved Space owns, never a renderer claim. */
function rootForSender(sender) {
  const key = keyOf(sender);
  if (key === null) return null;
  const root = selection.hostedRootFor(key);
  return root === null ? null : { key, root };
}

function isTrustedPage(sender) {
  if (launcherView && launcherView.webContents === sender) return true;
  if (pickerView && pickerView.webContents === sender) return true;
  return false;
}

/** Updater IPC is trusted-page-only and still checks the sender frame's scheme. */
function isUpdaterSender(event) {
  if (!isTrustedPage(event.sender)) return false;
  const url = event.senderFrame?.url ?? event.sender.getURL?.();
  if (typeof url !== "string") return false;
  try {
    const parsed = new URL(url);
    return parsed.protocol === `${UI_SCHEME}:` && parsed.hostname === "ui";
  } catch {
    return false;
  }
}

/** The deployment root the picker may open: its current Space first, then a recorded root. */
function pickerRoot() {
  const active = spaceEntries().spaces.find((space) => space.active);
  if (active) {
    const root = selection.hostedRootFor(active.key);
    if (root !== null) return { root, key: active.key };
  }
  for (const value of [...(model.roots ?? [])].reverse()) {
    const root = selection.normalizedRoot(value);
    if (root !== null) return { root, key: null };
  }
  return null;
}

function registerIpc() {
  ipcMain.handle("desktop:hosted-root", async (event) => {
    return rootForSender(event.sender)?.root ?? null;
  });

  ipcMain.handle("desktop:open-your-spaces", async (event) => {
    const source = rootForSender(event.sender);
    if (source === null) return { ok: false, message: "this page has no deployment root" };
    try {
      await openRoot(source.root, `${source.root}/`, source.key);
      return { ok: true };
    } catch (error) {
      return { ok: false, message: error?.message || String(error) };
    }
  });

  ipcMain.handle("desktop:spaces-root", (event) => {
    if (!isTrustedPage(event.sender)) return null;
    return pickerRoot()?.root ?? null;
  });

  ipcMain.handle("desktop:spaces-open-root", async (event) => {
    if (!isTrustedPage(event.sender)) return { ok: false };
    const target = pickerRoot();
    if (target === null) return { ok: false, message: "this app has no deployment root" };
    try {
      await openRoot(target.root, `${target.root}/`, target.key);
      closePicker();
      return { ok: true };
    } catch (error) {
      return { ok: false, message: error?.message || String(error) };
    }
  });

  ipcMain.handle("desktop:choose-local", async (event, useLocalComputer, useIsolatedComputers) => {
    if (!isTrustedPage(event.sender)) return { ok: false };
    try {
      await openLocalSpace(useLocalComputer === true, useIsolatedComputers === true);
      return { ok: true };
    } catch (error) {
      logLoadError("the local Space did not open", selection.LOCAL_KEY, error);
      void stopController(computerController(selection.LOCAL_KEY), { force: true });
      await stopSpace();
      await localSupervisor.stop();
      localUrl = null;
      localOrigin = null;
      await showLauncher();
      showLocalStartFailure(error);
      return { ok: false, message: error?.message || String(error) };
    }
  });

  // The saved Local Space's choices, for the launcher to change after the
  // first run. A change applies the next time the Local Space starts: the
  // running Space keeps the backend it started with, so its Hosted Computers
  // never move between Docker volumes and this computer's files mid-session.
  ipcMain.handle("desktop:local-settings", (event) => {
    if (!isTrustedPage(event.sender)) return null;
    return {
      localComputer: localComputerWanted(),
      isolatedComputers: isolatedComputersWanted(),
    };
  });

  ipcMain.handle("desktop:local-settings-set", (event, isolatedComputers) => {
    if (!isTrustedPage(event.sender)) return { ok: false };
    if (!model.local) return { ok: false, message: "this computer has no Local Space" };
    writeModel(selection.withIsolatedComputers(model, isolatedComputers === true));
    log(
      `isolated Hosted Computers will be ${isolatedComputers === true ? "on" : "off"} the next time the Local Space starts`,
    );
    refreshSpaceLists();
    return { ok: true };
  });

  ipcMain.handle("desktop:connect-remote", async (event, url) => {
    if (!isTrustedPage(event.sender)) return { ok: false };
    const target = String(url);
    try {
      await addRemoteSpace(target);
      return { ok: true };
    } catch (error) {
      logLoadError("could not connect to the Space", selection.originKey(target), error);
      return { ok: false, message: error?.message || String(error) };
    }
  });

  // The trusted pages' list. A Space page never reaches these.
  ipcMain.handle("desktop:spaces-list", async (event) => {
    if (!isTrustedPage(event.sender)) return { spaces: [], last: null };
    const answer = spaceEntries();
    void syncCatalog().then((changed) => {
      if (changed) refreshSpaceLists();
    });
    return answer;
  });

  ipcMain.handle("desktop:spaces-open", async (event, key) => {
    if (!isTrustedPage(event.sender)) return;
    closePicker();
    const target = String(key);
    try {
      await showSpace(target);
    } catch (error) {
      logLoadError("cannot open that Space", target, error);
      await showLauncher();
    }
  });

  ipcMain.handle("desktop:spaces-add", async (event, url) => {
    if (!isTrustedPage(event.sender)) return { ok: false };
    try {
      await addRemoteSpace(String(url));
      closePicker();
      installMenu();
      return { ok: true };
    } catch (error) {
      return { ok: false, message: error?.message || String(error) };
    }
  });

  ipcMain.handle("desktop:spaces-remove", async (event, key) => {
    if (!isTrustedPage(event.sender)) return { ok: false };
    const result = await removeSpace(String(key));
    installMenu();
    return result;
  });

  ipcMain.handle("desktop:spaces-rename", async (event, key, label) => {
    if (!isTrustedPage(event.sender)) return { ok: false };
    const result = renameSpace(String(key), String(label ?? ""));
    installMenu();
    return result;
  });

  ipcMain.handle("desktop:spaces-sync", async (event) => {
    if (!isTrustedPage(event.sender)) return { ok: false };
    const changed = await syncCatalog(true);
    if (changed) refreshSpaceLists();
    return { ok: true, changed };
  });

  ipcMain.handle("desktop:spaces-close", (event) => {
    if (!isTrustedPage(event.sender)) return;
    closePicker();
  });

  // A Space page's own narrow methods.
  ipcMain.handle("desktop:space-open-picker", (event, rect) => {
    const key = keyOf(event.sender);
    if (key === null) return;
    const anchor =
      rect && Number.isFinite(rect.x) && Number.isFinite(rect.y)
        ? { x: Math.round(rect.x), y: Math.round(rect.y), height: Math.round(rect.height ?? 0) }
        : null;
    void openPicker(anchor);
  });

  ipcMain.handle("desktop:space-label", (event) => {
    const key = keyOf(event.sender);
    if (key === null) return "";
    return labelFor(key);
  });

  // One-click pairing never takes a URL: the Space is the sender's own view.
  // The native dialog inside `connectLocalComputer` is the consent gate, so no
  // renderer can pair this machine without one. Only the one-use code crosses
  // back; the token and polling secret stay in the main process.
  ipcMain.handle("desktop:local-computer-connect", async (event) => {
    const key = keyOf(event.sender);
    if (key === null) return { ok: false, message: "this page is not a Space" };
    return connectLocalComputer(key);
  });

  // Only a saved Space view may learn which paired Computer is this machine,
  // and only when the pairing names that same Space. The id lets its page avoid
  // mirroring the screen back to itself; the credential stays in the main process.
  ipcMain.handle("desktop:local-computer-id", (event, candidateId) => {
    const key = keyOf(event.sender);
    if (key === null) return null;
    const spaceUrl = spaceOriginFor(key);
    if (spaceUrl === null) return null;
    for (const file of [computerConfigFile(), cliComputerConfigFile()]) {
      const id = file && localComputerId(binaryPath(), file, spaceUrl);
      if (id && (candidateId === undefined || candidateId === id)) return id;
    }
    return null;
  });

  // The shell update never crosses into a Space or deployment-root page.
  ipcMain.handle("updater:state", (event) => {
    if (!isUpdaterSender(event)) return null;
    return desktopUpdater?.getState() ?? null;
  });

  ipcMain.handle("updater:check", async (event) => {
    if (!isUpdaterSender(event) || !desktopUpdater) return { ok: false };
    return desktopUpdater.check({ manual: true });
  });

  ipcMain.handle("updater:install", async (event, options) => {
    if (!isUpdaterSender(event) || !desktopUpdater) return { ok: false };
    return desktopUpdater.install({ confirmed: options?.confirmed === true });
  });

  ipcMain.handle("updater:dismiss", (event) => {
    if (!isUpdaterSender(event) || !desktopUpdater) return { ok: false };
    return desktopUpdater.dismiss();
  });

  ipcMain.handle("updater:release-notes", async (event) => {
    if (!isUpdaterSender(event) || !desktopUpdater) return { ok: false };
    try {
      return await desktopUpdater.openReleaseNotes();
    } catch (error) {
      return { ok: false, message: error?.message || String(error) };
    }
  });
}

// ------------------------------------------------------------------ lifecycle ---

/** What the updater must stop and what its consent dialog may warn about. */
function updaterLocalState() {
  const controllers = [...computerControllers.values()];
  return {
    spaceRunning: Boolean(server),
    supervisorRunning: localSupervisor.isRunning(),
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
  log(error?.stack || String(error));
  desktopUpdater?.stop();
  void stopAllLocalComputers({ force: true });
  void stopSpace();
  void localSupervisor.stop();
  app.exit(1);
}

function hasLocalServices() {
  return Boolean(
    pairingSessions.size > 0 ||
    server ||
    localSupervisor.isActive() ||
    [...computerControllers.values()].some(
      (controller) =>
        controller.daemon ||
        controller.pairing ||
        controller.watcher ||
        controller.connect ||
        controller.pairingRequest ||
        controller.driverState === "installing",
    ) ||
    driverTasksRunning > 0 ||
    spaceStopTask,
  );
}

/** A new local service makes every older cleanup completion stale. */
function invalidateCleanup() {
  cleanupGeneration += 1;
  cleanupTask = null;
  cleanupDone = false;
}

function markLocalServiceStarted() {
  invalidateCleanup();
}

function cleanup() {
  if (cleanupDone) return Promise.resolve();
  if (cleanupTask !== null) return cleanupTask;
  const generation = ++cleanupGeneration;
  const running = (async () => {
    await Promise.all([stopAllLocalComputers(), driverTask]);
    // A stopped transaction can still be inside its CLI writer or its
    // conditional rollback; wait for it before this round is called done.
    await Promise.all([...pairingSessions].map((session) => session.done?.catch(() => {})));
    await stopSpace();
    // The Space goes first: it is the one that holds Workers and the bridge
    // registration. The Supervisor follows it.
    await localSupervisor.stop();
  })();
  const task = running.then(() => {
    if (generation === cleanupGeneration && cleanupTask === task && !hasLocalServices()) {
      cleanupDone = true;
    }
  }).finally(() => {
    if (cleanupTask === task) cleanupTask = null;
  });
  cleanupTask = task;
  return task;
}

/** The most cleanup rounds one quiesce waits before it reports failure. */
const QUIESCE_MAX_ROUNDS = 100;

/** Wait until the current local services are stopped and cleanup is complete. */
async function quiesce() {
  for (let round = 0; round < QUIESCE_MAX_ROUNDS; round += 1) {
    await cleanup();
    if (cleanupDone && !hasLocalServices()) return;
    // A child that never emits "close" would otherwise leave this loop in the
    // microtask queue and starve the "close" event and the installer timeout.
    await new Promise((resolve) => setImmediate(resolve));
  }
  throw new Error("local services did not stop; quit Neha and try again");
}

if (!app.requestSingleInstanceLock()) {
  app.quit();
} else {
  app.on("second-instance", () => {
    showMainWindow();
  });
  app.on("activate", showMainWindow);
  app.on("window-all-closed", () => {
    if (quitsWhenAllWindowsClosed({
      platform: process.platform,
      quitOnClose: model.quitOnClose,
      quitting,
    })) app.quit();
  });
  app.on("before-quit", (event) => {
    const libraryQuit = desktopUpdater?.consumeLibraryQuit();
    if (libraryQuit?.failed) {
      // BaseUpdater can schedule app.quit before its spawned installer fails.
      // The updater has already restored Ready; keep that recovered app open.
      event.preventDefault();
      return;
    }
    if (quitting) {
      // A repeated Quit during teardown must not skip the remaining services.
      if (!cleanupDone) event.preventDefault();
      return;
    }
    quitting = true;
    userQuitting = true;
    event.preventDefault();
    desktopUpdater?.stop();
    void (async () => {
      try {
        await quiesce();
      } catch (error) {
        // Never quit over a service that is still running, and never leave the
        // refusal as an unhandled rejection. Keep the app usable for a retry.
        log("Neha could not stop its local services:", error?.message || String(error));
        quitting = false;
        userQuitting = false;
        resumeComputerControllers();
        installMenu();
        desktopUpdater?.start();
        dialog.showErrorBox(
          "Neha did not quit",
          "Neha could not stop the Local Space or Local Computer. Quit again to retry, or stop them from the menu.",
        );
        return;
      }
      app.quit();
    })();
  });
  app.on("will-quit", () => {
    tray?.destroy();
    tray = null;
  });

  if (process.env.NEHA_DESKTOP_HOME) {
    fs.mkdirSync(process.env.NEHA_DESKTOP_HOME, { recursive: true });
    app.setPath("userData", path.resolve(process.env.NEHA_DESKTOP_HOME));
  }

  app.whenReady().then(async () => {
    installUiProtocol();
    model = readModel();
    installTray();
    createWindow();
    archiveLegacyData();
    registerIpc();
    // The first pairing read happens while a Space opens; a cold binary
    // would otherwise stall the menu that asks for it.
    void prefetchPairings(binaryPath(), computerConfigFile()).catch(() => {});
    desktopUpdater = updater.createDesktopUpdater({
      app,
      userDataDir,
      spaceHome,
      quiesce,
      getQuitState: () => ({ quitting, cleanupDone, userQuitting }),
      setQuitState: (next) => {
        quitting = next.quitting;
        cleanupDone = next.cleanupDone;
      },
      onInstallAborted: recoverLocalSpaceAfterAbortedInstall,
      localState: updaterLocalState,
      log,
      logger: desktopLog.scope("updater"),
      openExternal: (url) => shell.openExternal(url),
    });
    desktopUpdater.subscribe(() => {
      installMenu();
      broadcastUpdaterState();
    });
    desktopUpdater.start();
    installMenu();
    try {
      await openSavedSpace();
    } catch (error) {
      log(error?.stack || String(error));
      if (error?.cause) log("cause:", error.cause);
      // A saved Space may be temporarily offline. Keep the choice so the next
      // launch retries it.
      void stopAllLocalComputers({ force: true });
      await stopSpace();
      await localSupervisor.stop();
      await showLauncher();
    }
  }).catch(fail);
}

// The capture helper stays for the shell's screenshot check.
function maybeCapture() {
  const target = process.env.NEHA_DESKTOP_CAPTURE;
  if (!target || !mainWindow) return;
  setTimeout(async () => {
    try {
      const shown = activeView();
      if (!shown) return;
      const image = await shown.webContents.capturePage();
      fs.writeFileSync(target, image.toPNG());
      log(`wrote ${target}`);
    } catch (error) {
      log("cannot capture the client:", error.message);
    } finally {
      app.quit();
    }
  }, 1_500);
}
