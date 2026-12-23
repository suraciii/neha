// Local-first Neha desktop shell.
//
// The shell keeps several Spaces and shows one at a time. Each Space is its own
// view, so switching keeps every Space's session and every page keeps reporting
// the work it waits on through its title. The launcher and the Spaces picker are
// the only trusted pages; a Space page gets narrow methods and never the list
// or the shell updater.
const electronModule = require("electron");
const {
  app,
  BrowserWindow,
  dialog,
  globalShortcut,
  ipcMain,
  Menu,
  net,
  Notification,
  nativeTheme,
  powerMonitor,
  powerSaveBlocker,
  protocol,
  screen,
  session,
  shell,
  systemPreferences,
  Tray,
  WebContentsView,
} = electronModule;
const { spawn, spawnSync } = require("node:child_process");
const { randomBytes } = require("node:crypto");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const readline = require("node:readline");
const { pathToFileURL } = require("node:url");

const { applyAppIdentity, resolveAppIdentity } = require("./app-identity");
const selection = require("./selection");
const { probe, request: sendSpaceRequest, send } = require("./probe");
const { parseSpaceTitle } = require("./title");
const { parseStartupLine, startupUrl } = require("./startup");
const {
  ACTION_TARGET,
  CREDENTIAL_REJECTED,
  applyPairing,
  detectedMachineName: detectMachineName,
  findPairing,
  isLocalComputerAction,
  localComputerActionPhase,
  localComputerConnectFailure,
  localComputerDesktopUpdate,
  localComputerId,
  localComputerStatus,
  machineName,
  prefetchPairings,
  pairingWorkspace,
  pathsOverlap,
  pollRemotePairing,
  randomSecret,
  readPairings,
  redactLocalComputerLogLine,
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
const { ensureOfficeEngine } = require("./office-engine");
const logs = require("./logs");
const updater = require("./updater");
const { hidesOnClose, quitsWhenAllWindowsClosed, createLifecycle } = require("./lifecycle");
const { buildMenuTemplate } = require("./menu");
const { createTray, createTrayShell } = require("./tray");
const { cliInvocation } = require("./cli-process");
const createSpaceStore = require("./space-store");
const createDeepLink = require("./deep-link");
const { createRemoteAccessShell } = require("./remote-access");
const createDirect = require("./direct");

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
// Bounded waits for direct Space bridge children; tests shorten the poll.
ctx.DIRECT_BRIDGE_TIMEOUT_MS = createDirect.PAIR_TIMEOUT_MS;
ctx.DIRECT_DESCRIPTOR_POLL_MS = createDirect.DESCRIPTOR_POLL_MS;
ctx.DIRECT_STOP_TIMEOUT_MS = createDirect.STOP_TIMEOUT_MS;
// How long a finished remote Action keeps its Space named as working here.
// The daemon reports the end of an Action, not its start, so a Run's burst of
// short Actions keeps this on continuously and the window lapses soon after
// the work stops.
ctx.REMOTE_ACTION_ACTIVE_MS = 5_000;
ctx.appIdentity = resolveAppIdentity({
  isPackaged: app.isPackaged === true,
  env: process.env,
});
ctx.UI_SCHEME = "neha";
ctx.DEEP_LINK_SCHEME = ctx.appIdentity.deepLinkScheme;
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
ctx.errorView = undefined;
ctx.rootOrigin = null;
ctx.rootActive = false;
ctx.rootReturnKey = null;
ctx.errorTarget = null;
ctx.rootLoadError = null;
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
ctx.pickerGeneration = 0;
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

// Apply the shell's identity and `userData` path before configuring logs or
// acquiring Electron's single-instance lock so `Neha` and `Neha Dev` (and any
// explicit `NEHA_DESKTOP_HOME`) keep separate locks and log directories.
applyAppIdentity(app, ctx.appIdentity, {
  env: process.env,
  platform: process.platform,
  fs,
});

ctx.desktopLog = logs.configure(app);

ctx.catalogSync = null;
ctx.lastCatalogSync = 0;
ctx.QUIESCE_MAX_ROUNDS = 100;

const createWindows = require("./windows");
const createLocalSpace = require("./local-space");
const createComputer = require("./computer");
const createRemoteLogin = require("./remote-login");
const createDesktopLink = require("./desktop-link");
const createIpc = require("./ipc");
const { createCompanionShell } = require("./companion");
const { createSpaceMonitor } = require("./space-monitor");

const electron = {
  app,
  BrowserWindow,
  dialog,
  globalShortcut,
  ipcMain,
  Menu,
  net,
  Notification,
  nativeTheme,
  powerMonitor,
  powerSaveBlocker,
  protocol,
  screen,
  session,
  shell,
  systemPreferences,
  Tray,
  WebContentsView,
};
const lib = {
  spawn,
  spawnSync,
  randomBytes,
  fs,
  os,
  path,
  readline,
  pathToFileURL,
  selection,
  probe,
  sendSpaceRequest,
  send,
  parseSpaceTitle,
  parseStartupLine,
  startupUrl,
  applyPairing,
  findPairing,
  localComputerId,
  localComputerStatus,
  localComputerDesktopUpdate,
  isLocalComputerAction,
  localComputerActionPhase,
  localComputerConnectFailure,
  CREDENTIAL_REJECTED,
  machineName,
  detectedMachineName: detectMachineName,
  prefetchPairings,
  pairingWorkspace,
  pathsOverlap,
  pollRemotePairing,
  randomSecret,
  readPairings,
  redactLocalComputerLogLine,
  refreshPairing,
  removePairing,
  shortDigest,
  spaceKey,
  startRemotePairing,
  stopComputerDaemon,
  workspaceSlug,
  ACTION_TARGET,
  STATUS_TARGET,
  ensureAgentDesktop,
  MANIFEST,
  ensureOfficeRuntime,
  OFFICE_RUNTIME_MANIFEST,
  ensureOfficeEngine,
  logs,
  updater,
  hidesOnClose,
  quitsWhenAllWindowsClosed,
  buildMenuTemplate,
  createTray,
  cliInvocation,
  process,
  fetch: globalThis.fetch,
  setTimeout: globalThis.setTimeout,
  Date,
  clearTimeout: globalThis.clearTimeout,
  setInterval: globalThis.setInterval,
  clearInterval: globalThis.clearInterval,
  setImmediate: globalThis.setImmediate,
  AbortController: globalThis.AbortController,
  AbortSignal: globalThis.AbortSignal,
  URL: globalThis.URL,
  Response: globalThis.Response,
  TextDecoder: globalThis.TextDecoder,
  console,
};

// A Local Space is named after this computer when it is first set up.
ctx.detectedMachineName = lib.detectedMachineName;

const windows = createWindows({ ctx, electron, lib });
const localSpace = createLocalSpace({ ctx, electron, lib });
const direct = createDirect({ ctx, electron, lib });
const computer = createComputer({ ctx, electron, lib });
const remoteLogin = createRemoteLogin({ ctx, electron, lib });
const desktopLink = createDesktopLink({ ctx, electron, lib });
const ipc = createIpc({ ctx, electron, lib });
const companion = createCompanionShell({ ctx, electron, lib });
const spaceStore = createSpaceStore({ ctx, electron, lib });
const tray = createTrayShell({ ctx, electron, lib });
const deepLink = createDeepLink({ ctx, electron, lib });
const remoteAccess = createRemoteAccessShell({ ctx, electron, lib });
const lifecycle = createLifecycle({ ctx, electron, electronModule, lib });
ctx.spaceMonitor = createSpaceMonitor({ ctx, electron, lib });

// The domain modules are assembled here: the shell's surface is the union of
// their exports.
Object.assign(
  ctx,
  windows,
  localSpace,
  direct,
  computer,
  remoteLogin,
  desktopLink,
  ipc,
  companion,
  spaceStore,
  tray,
  deepLink,
  remoteAccess,
  lifecycle,
);

// The lifecycle tests evaluate this file in a VM and reach the shell's surface
// by name. The harness asks for the bridge; production exposes nothing beyond
// this module's own scope.
const testBridge = /** @type {any} */ (globalThis).__nehaTestBridge;
if (testBridge) {
  testBridge.published = { ctx, extras: { selection } };
}

lifecycle.start();
