// Local-first Neha desktop shell.
//
// The shell keeps several Spaces and shows one at a time. Each Space is its own
// view, so switching keeps every Space's session and every page keeps reporting
// the work it waits on through its title. The launcher and the Spaces picker are
// the only trusted pages; a Space page gets three narrow methods and never the
// list.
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
  WebContentsView,
} = require("electron");
const { spawn, spawnSync } = require("node:child_process");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const readline = require("node:readline");
const { pathToFileURL } = require("node:url");

const selection = require("./selection");
const { probe, send } = require("./probe");
const { parseSpaceTitle } = require("./title");
const { parseStartupLine } = require("./startup");
const logs = require("./logs");

const REPO_ROOT = path.resolve(__dirname, "../../..");
const START_TIMEOUT_MS = 20_000;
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
let pairing;
let loginWatcher;
let mainWindow;
let launcherView;
let pickerView;
let localOrigin;
let localUrl = null;
let localListening;
let activeKey = null;
let pickerOpen = false;
let pickerAnchor = null;
let quitting = false;
let cleanupDone = false;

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
  const env = { ...process.env, NEHA_HOME: spaceHome() };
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
  fs.rmSync(legacyAccountFile(), { force: true });
  log("removed the old automatic account; the next local Space starts with a normal sign-in");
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
  mainWindow.on("closed", () => {
    mainWindow = null;
  });
  session.defaultSession.setPermissionRequestHandler((_contents, _permission, callback) => {
    callback(false);
  });
}

/** A view that runs one page, with the shell's preload and no Node. */
function createView(url, entry = null) {
  const view = new WebContentsView({
    webPreferences: {
      contextIsolation: true,
      sandbox: true,
      nodeIntegration: false,
      preload: path.join(__dirname, "preload.js"),
    },
  });
  const contents = view.webContents;
  contents.setWindowOpenHandler(({ url: opened }) => {
    if (isExternalHttp(opened)) void shell.openExternal(opened);
    return { action: "deny" };
  });
  // A Space page keeps its own origin, except the loopback-to-canonical
  // `*.localhost` redirect and the deployment root's one Space sign-in page.
  const spaceKey = url.startsWith(UI_SCHEME) ? null : selection.originKey(url);
  contents.on("will-navigate", (event, next) => {
    if (!navigationAllowed(spaceKey, next)) {
      event.preventDefault();
      log(`blocked a navigation to ${logs.redactUrl(next)}`);
    }
  });
  contents.on("will-redirect", (event, next) => {
    if (!navigationAllowed(spaceKey, next)) {
      event.preventDefault();
      log(`blocked a redirect to ${logs.redactUrl(next)}`);
    }
  });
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

function navigationAllowed(spaceKey, value) {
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
  const active = activeView();
  if (active) active.setBounds({ x: 0, y: 0, width, height });
  if (pickerOpen && pickerView) {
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

function activeView() {
  if (activeKey === LAUNCHER_KEY) return launcherView ?? null;
  const entry = spaces.get(activeKey);
  return entry ? entry.view : null;
}

/** Shows one view alone, in front of the picker. */
function attach(view) {
  if (!mainWindow || !view) return;
  removeView(view);
  mainWindow.contentView.addChildView(view);
  for (const known of allViews()) {
    if (known !== view) removeView(known);
  }
  if (pickerOpen && pickerView) mainWindow.contentView.addChildView(pickerView);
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
  for (const entry of spaces.values()) views.push(entry.view);
  if (pickerView) views.push(pickerView);
  return views;
}

function showLauncher() {
  if (!mainWindow) throw new Error("the desktop window is not open");
  if (!launcherView) launcherView = createView(LAUNCHER_URL);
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
    let browser;
    let settled = false;
    const child = spawn(binary, ["serve", "--port", "0", "--ui", ui], {
      env: spaceEnv(),
      stdio: ["ignore", "pipe", "pipe"],
      windowsHide: true,
    });
    server = child;

    const finish = () => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      resolve({ child, listening, invite, browser });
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

function killTree(child) {
  if (!child || child.killed) return;
  if (process.platform === "win32" && child.pid) {
    spawnSync("taskkill", ["/PID", String(child.pid), "/T", "/F"], {
      stdio: "ignore",
      windowsHide: true,
    });
    return;
  }
  child.kill("SIGTERM");
}

async function stopSpace() {
  const child = server;
  server = undefined;
  if (child) killTree(child);
}

/** Starts the bundled Local Space once and remembers the page it serves. */
async function ensureLocalSpace(useLocalComputer) {
  if (localUrl) return localUrl;
  log("starting the local Space");
  const started = await startSpace(useLocalComputer);
  log(`the Space is ready at ${started.listening}`);
  const origin = await discoverOrigin(started.listening);
  log(`the browser origin is ${origin}`);
  localOrigin = origin;
  localListening = started.listening;
  localUrl = started.invite ? (started.browser || started.invite) : `${origin}/`;
  if (useLocalComputer) watchForLocalLogin(origin, started.listening);
  return localUrl;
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

/** Shows the Space `key` names, loading it when no live view holds it. */
async function showSpace(key) {
  if (!mainWindow) throw new Error("the desktop window is not open");
  const address = key === selection.LOCAL_KEY ? null : selection.addressOf(model, key);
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
  }
  entry.lastUsed = Date.now();
  activeKey = key;
  attach(entry.view);
  // A live view keeps the page it reached. Loading its address again would
  // revisit the invitation that page consumed, or drop what the User typed. A
  // Space whose last load failed is the exception: coming back is the retry.
  if (fresh || !entry.online) await entry.view.webContents.loadURL(entry.url);
  evictBeyondCap();
  // Loading the page may have settled the address to the host the Space serves,
  // which moves the entry's key: the saved last choice follows the entry.
  writeModel({ ...model, last: entry.key });
  applyWindowTitle();
  installMenu();
  pushAttention();
  maybeCapture();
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

/** One catalog pass at a time, and at most one every fifteen seconds. */
function syncCatalog() {
  if (catalogSync !== null) return catalogSync;
  if (Date.now() - lastCatalogSync < 15_000) return Promise.resolve(false);
  lastCatalogSync = Date.now();
  catalogSync = syncCatalogNow().finally(() => {
    catalogSync = null;
  });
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
  for (const root of model.roots ?? []) {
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
      if (JSON.stringify(next) === JSON.stringify(model)) continue;
      writeModel(next);
      changed = true;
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
  if (entry) {
    const wasActive = activeKey === entry.key;
    spaces.delete(entry.key);
    entry.view.webContents.close();
    if (wasActive) activeKey = null;
  }
  await clearSpaceCookies(entry?.origin ?? key);
  installMenu();
  if (activeKey === null && !pickerOpen) {
    try {
      const next = selection.nextAfterRemoval(model);
      if (next) await showSpace(next);
      else await showLauncher();
    } catch (error) {
      log("the next Space did not open:", error.message);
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
      if (!selection.isSpaceCookie(cookie.name)) continue;
      if (onlyName !== null && cookie.name !== onlyName) continue;
      await session.defaultSession.cookies.remove(origin, cookie.name);
    }
  } catch (error) {
    log("could not clear the Space's cookies:", error.message);
  }
}

async function spaceEntries() {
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

function stopLocalComputer() {
  if (loginWatcher) {
    loginWatcher.abort();
    loginWatcher = undefined;
  }
  if (pairing) {
    const child = pairing;
    pairing = undefined;
    killTree(child);
  }
  if (localComputer) {
    const child = localComputer;
    localComputer = undefined;
    killTree(child);
  }
}

function sessionCookieName(origin) {
  const match = /^neha-([^.]+)\.localhost$/.exec(new URL(origin).hostname);
  if (!match) throw new Error(`${origin} is not a local Space origin`);
  return `neha_session_${match[1]}`;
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

function watchForLocalLogin(origin, spaceUrl) {
  if (loginWatcher) return;
  const cookieName = sessionCookieName(origin);
  const controller = new AbortController();
  loginWatcher = controller;
  void (async () => {
    try {
      while (!controller.signal.aborted) {
        const cookies = await session.defaultSession.cookies.get({ url: origin });
        const cookie = cookies.find((item) => item.name === cookieName && item.value);
        if (cookie) {
          if (controller.signal.aborted) return;
          await startLocalComputer(spaceUrl, origin, cookie, controller.signal);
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

async function requestTicket(spaceUrl, cookie, signal) {
  // The session cookie is scoped to the Space's browser host, while this
  // trusted main-process request goes to loopback. Send its token the way the
  // CLI does, so the ticket endpoint authenticates without a browser Host.
  const response = await fetch(`${spaceUrl}/api/computer/ticket`, {
    method: "POST",
    headers: { authorization: `Bearer ${cookie.value}` },
    signal,
  });
  if (!response.ok) {
    throw new Error(`the Space did not issue a Local Computer ticket (${response.status})`);
  }
  const body = await response.json();
  if (typeof body?.ticket !== "string" || body.ticket.length === 0) {
    throw new Error("the Space returned no Local Computer ticket");
  }
  return body.ticket;
}

async function writeTicketFile(origin, spaceUrl, ticket) {
  const file = ticketFileFor(origin) || path.join(computerHome(), "local-computer.ticket");
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, JSON.stringify({ ticket, url: spaceUrl }), { mode: 0o600 });
  try { fs.chmodSync(file, 0o600); } catch {}
  return file;
}

async function runPairing(spaceUrl, ticketFile, signal) {
  if (signal.aborted) return false;
  fs.mkdirSync(computerHome(), { recursive: true });
  fs.mkdirSync(computerWorkspace(), { recursive: true });
  const args = [
    "computer",
    "pair",
    "--yes",
    "--space",
    spaceUrl,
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

async function waitForComputerConnected(child, timeoutMs = 10_000) {
  return new Promise((resolve) => {
    let settled = false;
    const finish = () => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      resolve();
    };
    const timer = setTimeout(finish, timeoutMs);
    child.stdout.on("data", (chunk) => {
      if (chunk.toString().includes("Connected to")) finish();
    });
    child.once("exit", finish);
    child.once("error", finish);
  });
}

/**
 * The bundled Local Computer serves the Local Space only.
 *
 * One Space, one Computer: a saved pairing records the Space it belongs to, and
 * a daemon that pointed elsewhere would act in a Space this shell is not showing.
 * A Space the User wants on this machine pairs on its own, from that Space.
 */
async function startLocalComputer(spaceUrl, origin, cookie, signal) {
  if (signal.aborted) return;
  if (process.platform === "darwin") {
    log("the Local Computer is not available on macOS yet");
    return;
  }
  let paired = fs.existsSync(computerConfigFile());
  if (paired) {
    try {
      const config = JSON.parse(fs.readFileSync(computerConfigFile(), "utf8"));
      if (config.space_url !== spaceUrl) {
        log("the saved Local Computer pairing belongs to another Space; not starting it here");
        return;
      }
    } catch (error) {
      log("the saved Local Computer pairing is unreadable; pairing again:", error.message);
      paired = false;
    }
  }
  if (!paired) {
    const ticket = await requestTicket(spaceUrl, cookie, signal);
    if (signal.aborted) return;
    const file = await writeTicketFile(origin, spaceUrl, ticket);
    if (!(await runPairing(spaceUrl, file, signal))) {
      if (!signal.aborted) log("the Local Computer could not pair; Chat is still available");
      return;
    }
  }
  if (signal.aborted) return;
  localComputer = spawn(binaryPath(), [
    "computer",
    "run",
    "--workspace",
    computerWorkspace(),
  ], {
    env: computerEnv(),
    stdio: ["ignore", "pipe", "pipe"],
    windowsHide: true,
  });
  localComputer.stdout.on("data", (chunk) => process.stdout.write(`[computer] ${chunk}`));
  localComputer.stderr.on("data", (chunk) => {
    process.stderr.write(`[computer:err] ${chunk}`);
    desktopLog.scope("computer").error(String(chunk).trimEnd());
  });
  localComputer.once("exit", (code, signal) => {
    log(`the Local Computer exited (${code ?? signal})`);
  });
  log(`started the Local Computer at ${computerWorkspace()}`);
  await waitForComputerConnected(localComputer);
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
  const location = selection.normalizeRemoteUrl(input);
  const key = selection.originKey(location);
  // Do not follow a redirect here: the Space may redirect to its browser host
  // (`*.localhost`), which Node cannot resolve on Windows. Chromium resolves it
  // when the window loads the address.
  const response = await probe(key);
  if (!(response.status >= 200 && response.status < 400)) {
    throw new Error(`the Space did not answer (${response.status})`);
  }
  writeModel(selection.withRemote(model, location));
  await showSpace(key);
  log(`opened the remote Space at ${key}`);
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
    }
  } catch (error) {
    log("the Space did not confirm the sign-out:", error.message);
  }
  if (cookieName !== null) await clearSpaceCookies(origin, cookieName);
  if (entry) {
    const wasActive = activeKey === entry.key;
    spaces.delete(entry.key);
    entry.view.webContents.close();
    if (wasActive) activeKey = null;
  }
  writeModel(selection.withoutRemote(model, key));
  // Forgetting the Space is done here; showing the next one is not part of it,
  // so a Space that cannot be reached leaves the removal reported as it is.
  if (activeKey === null) {
    const next = selection.nextAfterRemoval(model);
    try {
      if (next) await showSpace(next);
      else await showLauncher();
    } catch (error) {
      log("the next Space did not open:", error.message);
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
    log("the saved Space could not open:", error.message);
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
  if (next) void showSpace(next).catch((error) => log("cannot open that Space:", error.message));
  else void showLauncher();
}

// ----------------------------------------------------------------------- menu ---

function installMenu() {
  const spaceItems = model.remotes.map((entry) => {
    const key = selection.originKey(entry.url);
    const known = spaces.get(key);
    return {
      label: `${labelFor(key)}${known?.waiting ? ` (${known.waiting})` : ""}`,
      type: "radio",
      checked: activeKey === key,
      click: () => void showSpace(key).catch((error) => log("cannot open that Space:", error.message)),
    };
  });
  if (model.local) {
    spaceItems.unshift({
      label: "This computer",
      type: "radio",
      checked: activeKey === selection.LOCAL_KEY,
      click: () => void openLocalSpace(localComputerWanted()).catch((error) => {
        showLocalStartFailure(error);
        void showLauncher();
      }),
    });
  }
  const template = [
    ...(process.platform === "darwin" ? [{ role: "appMenu" }] : []),
    {
      label: "Neha",
      submenu: [
        { label: "Spaces…", accelerator: "CommandOrControl+Shift+K", click: () => void openPicker(null) },
        ...(spaceItems.length
          ? [{ type: "separator" }, ...spaceItems]
          : []),
        { type: "separator" },
        { label: "Add a Space…", click: () => void showLauncher() },
        {
          label: "Open Logs Folder",
          click: () => void shell.openPath(path.dirname(logs.logFile(app))),
        },
        { type: "separator" },
        { role: "quit" },
      ],
    },
    { role: "editMenu" },
  ];
  Menu.setApplicationMenu(Menu.buildFromTemplate(template));
}

// ------------------------------------------------------------------------ ipc ---

/** The Space key a webContents belongs to, or null when it is not one of ours. */
function keyOf(sender) {
  for (const entry of spaces.values()) {
    if (entry.view.webContents === sender) return entry.key;
  }
  return null;
}

function isTrustedPage(sender) {
  if (launcherView && launcherView.webContents === sender) return true;
  if (pickerView && pickerView.webContents === sender) return true;
  return false;
}

function registerIpc() {
  ipcMain.handle("desktop:choose-local", async (event, useLocalComputer) => {
    if (!isTrustedPage(event.sender)) return { ok: false };
    const enabled = useLocalComputer === true;
    try {
      await openLocalSpace(enabled);
      return { ok: true };
    } catch (error) {
      log(error?.stack || String(error));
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
    try {
      await addRemoteSpace(String(url));
      return { ok: true };
    } catch (error) {
      log(error?.stack || String(error));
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
    try {
      await showSpace(String(key));
    } catch (error) {
      log("cannot open that Space:", error.message);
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
}

// ------------------------------------------------------------------ lifecycle ---

function fail(error) {
  log(error?.stack || String(error));
  stopLocalComputer();
  void stopSpace();
  app.exit(1);
}

async function cleanup() {
  if (cleanupDone) return;
  cleanupDone = true;
  stopLocalComputer();
  await stopSpace();
}

if (!app.requestSingleInstanceLock()) {
  app.quit();
} else {
  app.on("second-instance", () => {
    if (mainWindow) {
      if (mainWindow.isMinimized()) mainWindow.restore();
      mainWindow.show();
      mainWindow.focus();
    }
  });
  app.on("window-all-closed", () => app.quit());
  app.on("before-quit", (event) => {
    if (quitting) return;
    quitting = true;
    event.preventDefault();
    void cleanup().finally(() => app.quit());
  });

  if (process.env.NEHA_DESKTOP_HOME) {
    fs.mkdirSync(process.env.NEHA_DESKTOP_HOME, { recursive: true });
    app.setPath("userData", path.resolve(process.env.NEHA_DESKTOP_HOME));
  }

  app.whenReady().then(async () => {
    installUiProtocol();
    model = readModel();
    createWindow();
    archiveLegacyAutoAdmin();
    registerIpc();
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
