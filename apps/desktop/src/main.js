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
const { localComputerId, localComputerStatus, stopComputerDaemon, STATUS_TARGET } = require("./local-computer");
const { ensureAgentDesktop, MANIFEST } = require("./agent-desktop");
const logs = require("./logs");
const updater = require("./updater");
const { hidesOnClose, quitsWhenAllWindowsClosed } = require("./lifecycle");
const { buildMenuTemplate } = require("./menu");
const { createTray } = require("./tray");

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
let localComputer;
let computerStatus = "Offline";
let stoppedFromMenu = false;
let pairing;
let loginWatcher;
let driverTask = Promise.resolve();
let driverTasksRunning = 0;
let driverState;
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
let pairingStopTask = null;
let localRecoveryTask = null;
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

/** One Space's live view and what the shell knows about it. */
const spaces = new Map();
/** The saved list, read once and written back through `writeModel`. */
let model = selection.emptyModel();

const desktopLog = logs.configure(app);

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

function computerWorkspace() {
  return path.join(userDataDir(), "workspace");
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

/** Replaces the saved list and returns what is now saved. */
function writeModel(next) {
  model = next;
  fs.mkdirSync(userDataDir(), { recursive: true });
  fs.writeFileSync(selectionFile(), JSON.stringify(selection.serialize(model), null, 2), {
    mode: 0o600,
  });
  try { fs.chmodSync(selectionFile(), 0o600); } catch {}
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
    let invite;
    let setup;
    let browser;
    let settled = false;
    const child = spawn(binary, ["serve", "--port", "0", "--ui", ui], {
      env: spaceEnv(),
      stdio: ["ignore", "pipe", "pipe"],
      windowsHide: true,
    });
    server = child;
    markLocalServiceStarted();

    const finish = () => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      resolve({ child, listening, invite, setup, browser });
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
      if (parsed.invite) invite = parsed.invite;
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

/** Starts the bundled Local Space once and remembers the page it serves. */
async function ensureLocalSpace(useLocalComputer) {
  if (localRecoveryTask !== null) await localRecoveryTask;
  if (localUrl) return localUrl;
  log("starting the local Space");
  const started = await startSpace(useLocalComputer);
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
    });
    localRecoveryTask = recovery;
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
  if (!localComputerWanted() || loginWatcher || localComputer) return;
  if (!localOrigin || !localListening) return;
  watchForLocalLogin(localOrigin, localListening);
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
      const next = selection.mergeCatalog(model, root, body.spaces);
      const listChanged = JSON.stringify(next.remotes) !== JSON.stringify(model.remotes);
      if (JSON.stringify(next) === JSON.stringify(model)) continue;
      writeModel(next);
      changed ||= listChanged;
      const kept = new Set(next.remotes.map((entry) => selection.originKey(entry.url)));
      for (const key of before) {
        if (key === null || kept.has(key)) continue;
        await dropCatalogSpace(key);
      }
    } catch (error) {
      log(`could not read the Spaces at ${root}:`, error.message);
    }
  }
  return changed;
}

/** Forgets a Space the catalog no longer lists, including its page and cookies. */
async function dropCatalogSpace(key) {
  const entry = spaces.get(key);
  if (rootReturnKey === key) rootReturnKey = null;
  if (entry) {
    const wasActive = activeKey === entry.key;
    spaces.delete(entry.key);
    entry.view.webContents.close();
    if (wasActive) activeKey = null;
  }
  await clearSpaceCookies(entry?.origin ?? key);
  installMenu();
  if (activeKey === null && !rootActive && !pickerOpen) {
    try {
      const next = selection.nextAfterRemoval(model);
      if (next) await showSpace(next);
      else await showLauncher();
    } catch (error) {
      logLoadError("the next Space did not open", next, error);
      await showLauncher();
    }
    applyWindowTitle();
    pushAttention();
  }
}

/** Clears the cookies one Space holds, keeping the deployment root session. */
async function clearSpaceCookies(origin, onlyName = null) {
  try {
    const cookies = await session.defaultSession.cookies.get({ url: origin });
    for (const cookie of cookies) {
      if (onlyName === null && !selection.isSpaceCookie(cookie.name)) continue;
      if (onlyName !== null && cookie.name !== onlyName) continue;
      await session.defaultSession.cookies.remove(origin, cookie.name);
    }
  } catch (error) {
    log("could not clear the Space's cookies:", error.message);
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

function stopLocalComputer(force = false) {
  if (loginWatcher) {
    loginWatcher.abort();
    loginWatcher = undefined;
  }
  driverState = undefined;
  let pairingClosed = Promise.resolve();
  if (pairing) {
    const child = pairing;
    pairing = undefined;
    const closed = waitForChildClose(child);
    const task = closed.finally(() => {
      if (pairingStopTask === task) pairingStopTask = null;
    });
    pairingClosed = task;
    pairingStopTask = task;
    killTree(child);
  } else if (pairingStopTask !== null) {
    pairingClosed = pairingStopTask;
  }
  // Keep the live status until that child closes. A failed termination leaves
  // the daemon visible and the Stop action available for a retry.
  const child = localComputer;
  const stopped = stopComputerDaemon(child, { force, log });
  if (mainWindow) installMenu();
  return Promise.all([stopped, pairingClosed]).then(() => {
    // A child that exited before its "close" event still held this handle.
    // Clear it here so hasLocalServices() and quiesce() observe one state.
    if (localComputer === child) {
      localComputer = undefined;
      computerStatus = "Offline";
      installMenu();
    }
  });
}

function stopLocalComputerFromMenu() {
  const force = stoppedFromMenu;
  stoppedFromMenu = true;
  void stopLocalComputer(force);
}

function installDriver() {
  const signal = loginWatcher?.signal;
  const spaceUrl = localOrigin;
  if (!signal || signal.aborted || driverState === "installing") return;
  const retry = driverState === "unavailable";
  driverState = "installing";
  driverTasksRunning += 1;
  markLocalServiceStarted();
  installMenu();
  // A stopped session can still be cleaning its staging directory. Serialize
  // installs across sessions, without ever delaying pairing or the daemon.
  driverTask = driverTask.then(async () => {
    if (signal.aborted) return;
    const manifest = app.isPackaged ? path.join(process.resourcesPath, MANIFEST)
      : path.join(REPO_ROOT, "eng", "agent-desktop", MANIFEST);
    try {
      const changed = await ensureAgentDesktop(computerHome(), manifest, { signal, log });
      if (signal.aborted) return;
      driverState = "installed";
      // A daemon that was already running advertised its old capabilities.
      // Wait for that exact child to exit before starting its replacement.
      const child = localComputer;
      if ((changed || retry) && child && child.exitCode === null && child.signalCode === null) {
        child.once("exit", () => {
          if (!signal.aborted) runLocalComputer(spaceUrl);
        });
        void stopComputerDaemon(child, { log });
      }
    } catch (error) {
      if (signal.aborted) return;
      driverState = "unavailable";
      log("could not install the app control driver:", error.message);
    }
    installMenu();
  }).finally(() => {
    driverTasksRunning -= 1;
  });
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
  if (loginWatcher || stoppedFromMenu) return;
  const cookieName = sessionCookieName(origin);
  const controller = new AbortController();
  loginWatcher = controller;
  markLocalServiceStarted();
  installDriver();
  void (async () => {
    try {
      while (!controller.signal.aborted) {
        const cookies = await session.defaultSession.cookies.get({ url: origin });
        const cookie = cookies.find((item) => item.name === cookieName && item.value);
        if (cookie) {
          if (controller.signal.aborted) return;
          await startLocalComputer(origin, cookie, controller.signal);
          return;
        }
        await wait(500, controller.signal);
      }
    } catch (error) {
      if (!controller.signal.aborted) {
        log("the Local Computer could not start; Chat is still available:", error.message);
      }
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

async function runPairing(origin, ticketFile, signal) {
  if (signal.aborted) return false;
  fs.mkdirSync(computerHome(), { recursive: true });
  fs.mkdirSync(computerWorkspace(), { recursive: true });
  const args = [
    "computer",
    "pair",
    "--yes",
    "--space",
    origin,
    "--ticket-file",
    ticketFile,
    "--workspace",
    computerWorkspace(),
  ];
  const child = spawn(binaryPath(), args, {
    env: computerEnv(),
    stdio: ["ignore", "pipe", "pipe"],
    windowsHide: true,
  });
  pairing = child;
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
    if (pairing === child) pairing = undefined;
  }
}

/**
 * The bundled Local Computer serves the Local Space only.
 *
 * One Space, one Computer: a saved pairing records the Space it belongs to, and
 * a daemon that pointed elsewhere would act in a Space this shell is not showing.
 * A Space the User wants on this machine pairs on its own, from that Space.
 */
async function startLocalComputer(origin, cookie, signal) {
  if (signal.aborted) return;
  let paired = fs.existsSync(computerConfigFile());
  if (paired) {
    try {
      JSON.parse(fs.readFileSync(computerConfigFile(), "utf8"));
    } catch (error) {
      log("the saved Local Computer pairing is unreadable; pairing again:", error.message);
      paired = false;
    }
  }
  if (!paired) {
    const ticket = await requestTicket(origin, cookie, signal);
    if (signal.aborted) return;
    const file = await writeTicketFile(origin, ticket);
    if (!(await runPairing(origin, file, signal))) {
      if (!signal.aborted) log("the Local Computer could not pair; Chat is still available");
      return;
    }
  }
  if (signal.aborted) return;
  runLocalComputer(origin);
}

function runLocalComputer(origin) {
  const child = spawn(binaryPath(), [
    "computer",
    "run",
    "--workspace",
    computerWorkspace(),
  ], {
    env: { ...computerEnv(), NEHA_DESKTOP_PID: String(process.pid), NEHA_DESKTOP_SPACE_URL: origin,
      NEHA_DESKTOP_STOP_ON_EOF: "1",
      NEHA_LOG_FORMAT: "json", NEHA_LOG: `${process.env.NEHA_LOG ?? "info"},${STATUS_TARGET}=debug` },
    // Give the managed daemon its own Unix process group for forced teardown.
    detached: process.platform !== "win32",
    stdio: ["pipe", "pipe", "pipe"],
    windowsHide: true,
  });
  localComputer = child;
  markLocalServiceStarted();
  child.stdin.on("error", (error) => log("the Local Computer stop pipe failed:", error.message));
  child.stdout.on("data", (chunk) => process.stdout.write(`[computer] ${chunk}`));
  readline.createInterface({ input: child.stderr }).on("line", (line) => {
    process.stderr.write(`[computer:err] ${line}\n`);
    desktopLog.scope("computer").error(line);
    if (localComputer !== child) return;
    const status = localComputerStatus(line);
    if (status && status !== computerStatus) {
      computerStatus = status;
      installMenu();
    }
  });
  child.once("error", (error) => {
    log("the Local Computer failed:", error.message);
    // A failed spawn sends only "error", with no pid and no "close". Leaving
    // the handle set makes hasLocalServices() true forever and quiesce() spin.
    if (localComputer === child) {
      localComputer = undefined;
      computerStatus = "Offline";
      installMenu();
    }
  });
  child.once("close", (code, signal) => {
    if (localComputer === child) {
      localComputer = undefined;
      computerStatus = "Offline";
      installMenu();
    }
    log(`the Local Computer exited (${code ?? signal})`);
  });
  computerStatus = "Offline";
  installMenu();
  log(`started the Local Computer at ${computerWorkspace()}`);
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

async function openLocalSpace(useLocalComputer) {
  // Returning to a Local Space that already runs keeps its daemon and the
  // consent the User gave for it; only a fresh start picks the choice again.
  const fresh = localUrl === null;
  if (fresh) {
    stopLocalComputer();
    writeModel(selection.withLocal(model, { localComputer: useLocalComputer }));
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
        void openLocalSpace(localComputerWanted()).catch((error) => {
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
  const template = buildMenuTemplate({
    platform: process.platform,
    quitOnClose: model.quitOnClose,
    driverState,
    driverLabels: DRIVER_LABEL,
    rootItem,
    spaceItems,
    computerStatus,
    canStopComputer: Boolean(loginWatcher || localComputer),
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
    onStopLocalComputer: stopLocalComputerFromMenu,
    onRetryDriver: installDriver,
    onQuitOnClose: (checked) => {
      writeModel(selection.setQuitOnClose(model, checked));
      installMenu();
    },
  });
  Menu.setApplicationMenu(Menu.buildFromTemplate(template));
  tray?.update({ status: computerStatus, canStopComputer: Boolean(loginWatcher || localComputer) });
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
    status: computerStatus,
    canStopComputer: Boolean(loginWatcher || localComputer),
    show: showMainWindow,
    stop: stopLocalComputerFromMenu,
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

  ipcMain.handle("desktop:choose-local", async (event, useLocalComputer) => {
    if (!isTrustedPage(event.sender)) return { ok: false };
    const enabled = useLocalComputer === true;
    try {
      await openLocalSpace(enabled);
      return { ok: true };
    } catch (error) {
      logLoadError("the local Space did not open", selection.LOCAL_KEY, error);
      stopLocalComputer();
      await stopSpace();
      localUrl = null;
      localOrigin = null;
      await showLauncher();
      showLocalStartFailure(error);
      return { ok: false, message: error?.message || String(error) };
    }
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

  // A Space page's own three methods.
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

  // Only a saved Space view may learn which paired Computer is this machine,
  // and only when the pairing names that same Space. The id lets its page avoid
  // mirroring the screen back to itself; the credential stays in the main process.
  ipcMain.handle("desktop:local-computer-id", (event, candidateId) => {
    const key = keyOf(event.sender);
    if (key === null) return null;
    const spaceUrl = key === selection.LOCAL_KEY ? localListening : spaces.get(key)?.origin;
    for (const file of [computerConfigFile(), cliComputerConfigFile()]) {
      const id = file && localComputerId(file, spaceUrl);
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

function fail(error) {
  log(error?.stack || String(error));
  desktopUpdater?.stop();
  stopLocalComputer();
  void stopSpace();
  app.exit(1);
}

function hasLocalServices() {
  return Boolean(
    server ||
    localComputer ||
    pairing ||
    loginWatcher ||
    driverTasksRunning > 0 ||
    spaceStopTask ||
    pairingStopTask,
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
    await Promise.all([stopLocalComputer(), driverTask]);
    await stopSpace();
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
      localState: () => ({
        spaceRunning: Boolean(server),
        computerRunning: Boolean(localComputer || pairing || loginWatcher),
        remoteSession: computerStatus === "Being watched remotely" || computerStatus === "Controlled remotely",
      }),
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
      stopLocalComputer();
      await stopSpace();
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
