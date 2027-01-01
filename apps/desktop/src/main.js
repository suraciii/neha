// Local-first Neha desktop shell.
//
// The shell keeps several Spaces and shows one at a time. Each Space is its own
// view, so switching keeps every Space's session and every page keeps reporting
// the work it waits on through its title. The launcher and the Spaces picker are
// the only trusted pages; a Space page gets narrow methods and never the list
// or the shell updater.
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
const { parseStartupLine, parseStartupRefusal, startupUrl } = require("./startup");
const {
  CREDENTIAL_REJECTED,
  applyPairing,
  desktopControlStatus,
  detectedMachineName: detectMachineName,
  findPairing,
  localComputerId,
  machineName,
  parseDesktopControlEvent,
  prefetchPairings,
  pairingWorkspace,
  pathsOverlap,
  pollRemotePairing,
  randomSecret,
  readPairings,
  redactLocalComputerLogLine,
  refreshPairing,
  removePairing,
  sendDesktopUpdateProgress,
  shortDigest,
  spaceKey,
  startRemotePairing,
  stopComputerDaemon,
  workspaceSlug,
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
const { createDesktopPowerShell } = require("./desktop-power");
const createDirect = require("./direct");
const createWindows = require("./windows");
const createLocalSpace = require("./local-space");
const createLocalSpaceRecovery = require("./local-space-recovery");
const createComputer = require("./computer");
const createRemoteLogin = require("./remote-login");
const createDesktopLink = require("./desktop-link");
const createIpc = require("./ipc");
const { createCompanionShell } = require("./companion");
const { createSpaceMonitor } = require("./space-monitor");

/**
 * Constructs one desktop shell instance with its domain modules wired together.
 *
 * Electron is loaded lazily here so plain Node tests can require this module
 * and pass fakes without initializing Electron or installing global log crash
 * handlers. Calling `start()` acquires Electron's single-instance lock and
 * begins startup.
 *
 * @param {import("./shell-context").DesktopShellOptions} [options]
 * @returns {import("./shell-context").DesktopShell}
 */
function createDesktopShell(options = {}) {
  const electronModule = /** @type {typeof import("electron")} */ (
    options.electronModule ?? options.electron ?? require("electron")
  );
  const electronOverride = options.electron;
  /** @param {keyof import("./shell-context").ShellElectron} name */
  const pickElectron = (name) =>
    electronOverride && Object.hasOwn(electronOverride, name)
      ? electronOverride[name]
      : /** @type {any} */ (electronModule)[name];

  const app = pickElectron("app");
  const BrowserWindow = pickElectron("BrowserWindow");
  const dialog = pickElectron("dialog");
  const globalShortcut = pickElectron("globalShortcut");
  const ipcMain = pickElectron("ipcMain");
  const Menu = pickElectron("Menu");
  const net = pickElectron("net");
  const Notification = pickElectron("Notification");
  const nativeTheme = pickElectron("nativeTheme");
  const powerMonitor = pickElectron("powerMonitor");
  const powerSaveBlocker = pickElectron("powerSaveBlocker");
  const protocol = pickElectron("protocol");
  const screen = pickElectron("screen");
  const session = pickElectron("session");
  const shell = pickElectron("shell");
  const systemPreferences = pickElectron("systemPreferences");
  const Tray = pickElectron("Tray");
  const WebContentsView = pickElectron("WebContentsView");

  /** @type {import("./shell-context").ShellElectron} */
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
  if (electronOverride && Object.hasOwn(electronOverride, "clipboard")) {
    /** @type {any} */ (electron).clipboard = electronOverride.clipboard;
  }

  const baseProcess = options.process ?? options.lib?.process ?? process;
  const shellProcess =
    options.env !== undefined
      ? /** @type {NodeJS.Process} */ ({
          env: { ...options.env },
          pid: baseProcess.pid,
          platform: baseProcess.platform,
          arch: baseProcess.arch,
          argv: baseProcess.argv,
          execPath: baseProcess.execPath,
          resourcesPath: baseProcess.resourcesPath,
          versions: baseProcess.versions,
          stdout: baseProcess.stdout,
          stderr: baseProcess.stderr,
        })
      : baseProcess;

  /** @type {import("./shell-context").ShellLib} */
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
    parseStartupRefusal,
    startupUrl,
    applyPairing,
    findPairing,
    localComputerId,
    desktopControlStatus,
    parseDesktopControlEvent,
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
    sendDesktopUpdateProgress,
    shortDigest,
    spaceKey,
    startRemotePairing,
    stopComputerDaemon,
    workspaceSlug,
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
    ...options.lib,
    process: shellProcess,
  };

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
  // A Local Space drains for up to 20 seconds before exiting; an update waits
  // past that drain plus its shutdown tail instead of killing it early.
  ctx.SPACE_UPDATE_STOP_TIMEOUT_MS = 30_000;
  ctx.READY_GRACE_MS = 300;
  // Bounded waits for direct Space bridge children; tests shorten the poll.
  ctx.DIRECT_BRIDGE_TIMEOUT_MS = createDirect.PAIR_TIMEOUT_MS;
  ctx.DIRECT_DESCRIPTOR_POLL_MS = createDirect.DESCRIPTOR_POLL_MS;
  ctx.DIRECT_STOP_TIMEOUT_MS = createDirect.STOP_TIMEOUT_MS;
  // How long the end of a remote Action keeps its Space named as working here.
  // The daemon reports Action starts, finishes, and cancellations, so a Run's
  // burst of short Actions keeps this on continuously and the window lapses
  // soon after the work stops.
  ctx.REMOTE_ACTION_ACTIVE_MS = 5_000;
  ctx.appIdentity = resolveAppIdentity({
    isPackaged: app.isPackaged === true,
    env: lib.process.env,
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

  protocol?.registerSchemesAsPrivileged?.([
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
  ctx.localSpaceRecovery = null;
  ctx.localSpaceRestoreTask = null;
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
  ctx.model = lib.selection.emptyModel();

  // Apply the shell's identity and `userData` path before configuring logs or
  // acquiring Electron's single-instance lock so `Neha` and `Neha Dev` (and any
  // explicit `NEHA_DESKTOP_HOME`) keep separate locks and log directories.
  applyAppIdentity(app, ctx.appIdentity, {
    env: lib.process.env,
    platform: lib.process.platform,
    fs: lib.fs,
  });

  ctx.desktopLog = lib.logs.configure(app);

  // Device-local power control and the desktop session control events. It
  // creates both powerSaveBlockers and the powerMonitor listeners before any
  // Space or daemon can start.
  const desktopPower = createDesktopPowerShell({ ctx, electron, lib });

  ctx.catalogSync = null;
  ctx.lastCatalogSync = 0;
  ctx.QUIESCE_MAX_ROUNDS = 100;

  // A Local Space is named after this computer when it is first set up.
  ctx.detectedMachineName = lib.detectedMachineName;

  const windows = createWindows({ ctx, electron, lib });
  const localSpace = createLocalSpace({ ctx, electron, lib });
  const localSpaceRecovery = createLocalSpaceRecovery({ ctx, electron, lib });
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
    localSpaceRecovery,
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
    desktopPower,
    lifecycle,
  );

  return {
    ctx,
    electron,
    electronModule,
    lib,
    start: lifecycle.start,
    cleanup: lifecycle.cleanup,
    quiesce: lifecycle.quiesce,
  };
}

module.exports = { createDesktopShell };
