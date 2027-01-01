// Non-VM test harness for the desktop shell.
//
// Constructs real shell instances through `createDesktopShell` with isolated
// temporary directories, tracked timers cleared in `t.after`, and safe default
// stubs so tests never load Electron, install `electron-log` crash handlers,
// download drivers/office runtimes, or send real OS signals to synthetic PIDs.
const childProcess = require("node:child_process");
const { EventEmitter } = require("node:events");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const { PassThrough } = require("node:stream");

const { stopComputerDaemon } = require("../../src/local-computer");
const { createDesktopShell } = require("../../src/main");

const FAKE_UI_DIR = path.join(__dirname, "fake-ui");
const fakePids = new Set();
const homeSettlers = new Map();

/** Marks a synthetic pid so test termination stubs keep it inside the test. */
function fakePid(pid) {
  if (Number.isInteger(pid) && pid > 0) fakePids.add(pid);
  return pid;
}

function flush() {
  return new Promise((resolve) => setImmediate(resolve));
}

/** A spawned Local Computer with streams but no real process behind it. */
function fakeComputerChild({ pid, exitCode = null, spawn = true } = {}) {
  fakePid(pid);
  const child = new EventEmitter();
  child.pid = pid;
  child.exitCode = exitCode;
  child.signalCode = null;
  child.killed = false;
  child.spawned = false;
  child.stdin = new PassThrough();
  child.stdout = new PassThrough();
  child.stderr = new PassThrough();
  child.kill = () => {
    child.killed = true;
  };
  // A real child emits `spawn` after a successful launch; the shell waits for
  // that event before it calls a pairing transaction connected.
  if (spawn) {
    setImmediate(() => {
      child.emit("spawn");
      child.spawned = true;
    });
  }
  return child;
}

function createTestShell(t, options = {}) {
  // A test may reopen the same desktop profile by passing `home`; the call
  // that created it owns its removal.
  const ownHome = options.home === undefined;
  const home = options.home ?? fs.mkdtempSync(path.join(os.tmpdir(), "neha-shell-test-"));
  const activeTimeouts = new Map();
  const activeIntervals = new Map();
  const clearTrackedTimers = () => {
    for (const [id, clear] of activeTimeouts) clear(id);
    activeTimeouts.clear();
    for (const [id, clear] of activeIntervals) clear(id);
    activeIntervals.clear();
  };

  let shell = null;
  let settled = false;
  async function settleBackgroundWork() {
    if (settled) return;
    settled = true;
    clearTrackedTimers();
    const waits = [];
    const ctx = shell?.ctx;
    if (ctx) {
      ctx.quitting = true;
      ctx.desktopUpdater?.stop?.();
      ctx.spaceMonitor?.stop?.();
      for (const session of ctx.pairingSessions ?? []) {
        session.cancelled = true;
        session.abort?.abort();
        if (session.done) waits.push(session.done);
      }
      for (const controller of ctx.computerControllers?.values?.() ?? []) {
        if (controller.restartTimer !== undefined) {
          trackedClearTimeout(controller.restartTimer);
          controller.restartTimer = undefined;
        }
        if (controller.idleRestartTimer !== undefined) {
          trackedClearTimeout(controller.idleRestartTimer);
          controller.idleRestartTimer = undefined;
        }
        controller.watcher?.abort?.();
        controller.connect?.abort?.abort?.();
      }
      if (ctx.driverTask) waits.push(ctx.driverTask);
      ctx.cancelOfficeRuntime?.();
      if (ctx.officeTask) waits.push(ctx.officeTask);
    }
    if (waits.length > 0) {
      let guard;
      await Promise.race([
        Promise.allSettled(waits),
        new Promise((resolve) => {
          guard = setTimeout(resolve, 2000);
          guard.unref();
        }),
      ]);
      clearTimeout(guard);
    }
    clearTrackedTimers();
  }

  let settlers = homeSettlers.get(home);
  if (settlers === undefined) {
    settlers = new Set();
    homeSettlers.set(home, settlers);
  }
  settlers.add(settleBackgroundWork);

  // Registered right after creating `home` so a throw during shell setup still
  // clears timers and deletes the temporary profile.
  if (ownHome) {
    t.after(async () => {
      const group = homeSettlers.get(home);
      homeSettlers.delete(home);
      if (group !== undefined) {
        await Promise.all([...group].map((fn) => fn()));
      }
      fs.rmSync(home, { recursive: true, force: true, maxRetries: 10, retryDelay: 50 });
    });
  } else {
    t.after(async () => {
      const group = homeSettlers.get(home);
      if (group !== undefined) {
        group.delete(settleBackgroundWork);
        if (group.size === 0) homeSettlers.delete(home);
      }
      await settleBackgroundWork();
    });
  }

  const trackedSetTimeout = (fn, delay, ...args) => {
    const clear = clearTimeout;
    const id = setTimeout(() => {
      activeTimeouts.delete(id);
      fn(...args);
    }, delay);
    activeTimeouts.set(id, clear);
    return id;
  };
  const trackedClearTimeout = (id) => {
    const clear = activeTimeouts.get(id) ?? clearTimeout;
    activeTimeouts.delete(id);
    clear(id);
  };
  const trackedSetInterval = (fn, delay, ...args) => {
    const clear = clearInterval;
    const id = setInterval(fn, delay, ...args);
    activeIntervals.set(id, clear);
    return id;
  };
  const trackedClearInterval = (id) => {
    const clear = activeIntervals.get(id) ?? clearInterval;
    activeIntervals.delete(id);
    clear(id);
  };

  const handlers = new Map();
  const ipc = new Map();
  const dialogs = [];
  const openDialogs = [];
  const saveDialogs = [];
  const openPaths = [];
  const revealed = [];
  const errors = [];
  const notifications = [];
  const openedExternal = [];
  const configHome = options.configHome ?? path.join(home, "config");
  const sessionCookies = [];
  const cookiesSet = [];
  const sessionFetches = [];
  const stdoutWrites = [];
  const webRequestHandlers = { onHeadersReceived: undefined };
  let menu = null;
  let dialogResponse = options.dialogResponse ?? 0;
  let openDialogResult = options.openDialogResult ?? { canceled: true, filePaths: [] };
  let saveDialogResult = options.saveDialogResult ?? { canceled: true };
  let quitCalls = 0;

  class FakeNotification {
    constructor(noticeOptions) {
      this.options = noticeOptions;
      this.handlers = new Map();
      this.shown = false;
      notifications.push(this);
    }
    static isSupported() {
      return options.notificationSupported ?? true;
    }
    on(name, handler) {
      this.handlers.set(name, handler);
      return this;
    }
    show() {
      this.shown = true;
    }
    emit(name) {
      this.handlers.get(name)?.();
    }
  }

  const baseElectron = {
    app: {
      isPackaged: false,
      getVersion: () => "0.0.0",
      getLocale: () => "en-US",
      getPreferredSystemLanguages: () => ["en-US"],
      requestSingleInstanceLock: () => true,
      on: (name, handler) => handlers.set(name, handler),
      once: () => {},
      removeListener: () => {},
      whenReady: () => ({
        // biome-ignore lint/suspicious/noThenProperty: test fake mirrors Electron's thenable whenReady.
        then: (callback) => {
          options.onReady?.(callback);
          return { catch: () => {} };
        },
      }),
      getPath: () => home,
      setPath: () => {},
      quit: () => {
        let prevented = false;
        handlers.get("before-quit")?.({
          preventDefault: () => {
            prevented = true;
          },
        });
        if (!prevented) quitCalls += 1;
      },
      exit: () => {},
    },
    BrowserWindow: options.BrowserWindow ?? class {},
    WebContentsView: options.WebContentsView ?? class {},
    Tray: options.Tray,
    dialog: {
      showErrorBox: (title, message) => errors.push({ title, message }),
      showMessageBox: async (windowOrOptions, maybeOptions) => {
        const boxOptions = maybeOptions ?? windowOrOptions;
        dialogs.push(boxOptions);
        const response =
          typeof dialogResponse === "function" ? await dialogResponse(boxOptions) : dialogResponse;
        return { response };
      },
      showOpenDialog: async (windowOrOptions, maybeOptions) => {
        const window = maybeOptions === undefined ? null : windowOrOptions;
        const dialogOptions = maybeOptions ?? windowOrOptions;
        openDialogs.push({ window, options: dialogOptions });
        const result =
          typeof openDialogResult === "function"
            ? await openDialogResult(dialogOptions)
            : openDialogResult;
        return result ?? { canceled: true, filePaths: [] };
      },
      showSaveDialog: async (windowOrOptions, maybeOptions) => {
        const window = maybeOptions === undefined ? null : windowOrOptions;
        const dialogOptions = maybeOptions ?? windowOrOptions;
        saveDialogs.push({ window, options: dialogOptions });
        const result =
          typeof saveDialogResult === "function"
            ? await saveDialogResult(dialogOptions)
            : saveDialogResult;
        return result ?? { canceled: true };
      },
    },
    ipcMain: { handle: (name, handler) => ipc.set(name, handler) },
    Menu: {
      buildFromTemplate: (value) => value,
      setApplicationMenu: (value) => {
        menu = value;
      },
    },
    net: { fetch: async () => new Response("Not found", { status: 404 }) },
    powerSaveBlocker: options.powerSaveBlocker,
    Notification: options.Notification ?? FakeNotification,
    protocol: { registerSchemesAsPrivileged: () => {}, handle: () => {} },
    session: {
      defaultSession: {
        setPermissionRequestHandler: () => {},
        setPermissionCheckHandler: () => {},
        cookies: {
          get: async () => sessionCookies.map((cookie) => ({ ...cookie })),
          set: async (details) => {
            cookiesSet.push(details);
            const next = {
              name: details.name,
              value: details.value,
              url: details.url,
              path: details.path,
              httpOnly: details.httpOnly,
              secure: details.secure,
              sameSite: details.sameSite,
              expirationDate: details.expirationDate,
            };
            const index = sessionCookies.findIndex((cookie) => cookie.name === next.name);
            if (index >= 0) sessionCookies[index] = next;
            else sessionCookies.push(next);
          },
          remove: async (_url, name) => {
            const index = sessionCookies.findIndex((cookie) => cookie.name === name);
            if (index >= 0) sessionCookies.splice(index, 1);
          },
        },
        webRequest: {
          onHeadersReceived: (handler) => {
            webRequestHandlers.onHeadersReceived = handler;
          },
        },
        fetch: async (url, init) => {
          sessionFetches.push({ url: String(url), options: init });
          if (typeof options.sessionFetch === "function") return options.sessionFetch(url, init);
          return new Response("Not found", { status: 404 });
        },
      },
      // Page previews stay inert unless a test opts into the renderer session;
      // enabling them by default would leave a real polling timer running.
      ...(options.pagePreviews === true || typeof options.sessionFetch === "function"
        ? {
            fromPartition: () => ({
              webRequest: { onBeforeRequest: () => {} },
              setPermissionRequestHandler: () => {},
              setPermissionCheckHandler: () => {},
            }),
          }
        : {}),
    },
    shell: {
      openExternal: async (url) => {
        openedExternal.push(url);
      },
      openPath: async (target) => {
        openPaths.push(target);
        return "";
      },
      showItemInFolder: (target) => {
        revealed.push(target);
      },
    },
  };
  const electron = { ...baseElectron, ...options.electron };
  for (const cookie of options.cookies ?? []) sessionCookies.push({ ...cookie });

  const logLines = [];
  const defaultLogs = {
    configure: () => ({
      info: (...args) => logLines.push(args.map(String).join(" ")),
      scope: () => ({ error: (...args) => logLines.push(args.map(String).join(" ")) }),
    }),
    redactText: String,
    redactUrl: String,
    logFile: () => path.join(home, "neha-desktop.log"),
    tail: () => "",
  };

  const flavorEnv =
    options.flavor === undefined && !Object.hasOwn(options, "flavor")
      ? { NEHA_DESKTOP_FLAVOR: "stable" }
      : options.flavor
        ? { NEHA_DESKTOP_FLAVOR: options.flavor }
        : {};
  const env = {
    ...flavorEnv,
    NEHA_DESKTOP_HOME: home,
    NEHA_BIN: path.join(__dirname, "fake-neha.js"),
    NEHA_UI_DIR: FAKE_UI_DIR,
    NEHA_WORKSPACE_BASE: path.join(home, "workspaces"),
    NEHA_OFFICE_RUNTIME: "0",
    NEHA_OFFICE_RUNTIME_ROOT: path.join(home, "office-runtime"),
    XDG_CONFIG_HOME: configHome,
    LOCALAPPDATA: configHome,
    APPDATA: configHome,
    ...options.env,
  };
  for (const [key, value] of Object.entries(env)) {
    if (value === undefined) delete env[key];
  }

  const shellProcess = {
    env,
    pid: process.pid,
    platform: options.platform ?? process.platform,
    arch: process.arch,
    argv: options.argv ?? [],
    execPath: process.execPath,
    resourcesPath: options.resourcesPath ?? process.resourcesPath,
    versions: process.versions,
    stdout: {
      write(chunk) {
        stdoutWrites.push(String(chunk));
      },
    },
    stderr: { write() {} },
    ...options.process,
  };

  // Keep test daemons with synthetic PIDs from invoking real `process.kill`,
  // `taskkill`, or host `/proc` / `ps` scans on CI runners, while still running
  // stdin close and close waits.
  const safeStopComputerDaemon = (child, stopOptions = {}) => {
    const platform = stopOptions.platform ?? shellProcess.platform;
    const allowReal = Boolean(options.allowRealDaemonKill && !(child && fakePids.has(child.pid)));
    return stopComputerDaemon(child, {
      ...options.stopDaemonOptions,
      ...(allowReal
        ? {}
        : {
            readProcessTable: () => [],
            kill: () => true,
            spawnSync: () => ({
              pid: 0,
              output: [null, "", ""],
              stdout: "",
              stderr: "",
              status: 0,
              signal: null,
              error: undefined,
            }),
          }),
      ...stopOptions,
      platform,
    });
  };

  const safeSpawnSync = (command, args, spawnOptions) => {
    if (Array.isArray(args) && /^(?:.*[\\/])?taskkill(?:\.exe)?$/i.test(String(command))) {
      const flag = args.indexOf("/PID");
      const pid = flag >= 0 ? Number(args[flag + 1]) : NaN;
      if (fakePids.has(pid)) {
        return {
          pid: 0,
          output: [null, "", ""],
          stdout: "",
          stderr: "",
          status: 0,
          signal: null,
          error: undefined,
        };
      }
    }
    return childProcess.spawnSync(command, args, spawnOptions);
  };

  const libOverrides = {
    logs: defaultLogs,
    stopComputerDaemon: safeStopComputerDaemon,
    spawn: options.childProcess?.spawn ?? childProcess.spawn,
    spawnSync: options.childProcess?.spawnSync ?? safeSpawnSync,
    fs: options.fs ?? { ...fs, fsyncSync: () => {} },
    ...(options.fetch ? { fetch: options.fetch } : {}),
    ...(!options.allowDriverInstall ? { ensureAgentDesktop: async () => false } : {}),
    ...(!options.allowPairingPrefetch
      ? {
          prefetchPairings: options.prefetchPairings ?? (async () => ({ version: 2, spaces: [] })),
        }
      : {}),
    setTimeout: options.timers?.setTimeout ?? trackedSetTimeout,
    clearTimeout: options.timers?.clearTimeout ?? trackedClearTimeout,
    setInterval: options.timers?.setInterval ?? trackedSetInterval,
    clearInterval: options.timers?.clearInterval ?? trackedClearInterval,
    console: { error() {} },
    ...options.lib,
  };

  shell = createDesktopShell({
    electron,
    electronModule: options.electronModule ?? electron,
    lib: libOverrides,
    process: shellProcess,
  });

  if (options.autoStart !== false) {
    shell.start();
  }

  // Keep unit tests off live GitHub/npm driver downloads unless a test
  // explicitly opts into the driver installer with a local fixture.
  if (!options.allowDriverInstall) {
    shell.ctx.installDriver = () => {};
  }

  return {
    shell,
    ctx: shell.ctx,
    electron: shell.electron,
    lib: shell.lib,
    process: shell.lib.process,
    handlers,
    ipc,
    dialogs,
    openDialogs,
    saveDialogs,
    openPaths,
    revealed,
    errors,
    logLines,
    notifications,
    openedExternal,
    cookiesSet,
    sessionFetches,
    sessionCookies,
    stdoutWrites,
    webRequest: webRequestHandlers,
    configHome,
    home,
    menu: () => menu,
    setDialogResponse(value) {
      dialogResponse = value;
    },
    setOpenDialogResult(value) {
      openDialogResult = value;
    },
    setSaveDialogResult(value) {
      saveDialogResult = value;
    },
    quitCalls: () => quitCalls,
    cleanup() {
      clearTrackedTimers();
      const group = homeSettlers.get(home);
      if (group !== undefined) {
        group.delete(settleBackgroundWork);
        if (group.size === 0) homeSettlers.delete(home);
      }
      fs.rmSync(home, { recursive: true, force: true, maxRetries: 10, retryDelay: 50 });
    },
  };
}

/** A fake Electron Tray constructor that records each tray's icon, tooltip, menu, and handlers. */
function createRecordingTray() {
  const trays = [];
  class RecordingTray {
    constructor(icon) {
      this.icon = icon;
      this.handlers = {};
      trays.push(this);
    }
    setToolTip(value) {
      this.tooltip = value;
    }
    setContextMenu(value) {
      this.menu = value;
    }
    on(name, listener) {
      this.handlers[name] = listener;
    }
    destroy() {}
  }
  return { trays, Tray: RecordingTray };
}

/** A fake BrowserWindow instance covering the shell surface used by view/navigation tests. */
function createFakeWindow(overrides = {}) {
  const titles = [];
  return {
    titles,
    isDestroyed: () => false,
    isMinimized: () => false,
    isVisible: () => true,
    show: () => {},
    hide: () => {},
    focus: () => {},
    setTitle: (title) => titles.push(title),
    contentView: { addChildView: () => {}, removeChildView: () => {} },
    getContentSize: () => [1200, 800],
    ...overrides,
  };
}

/** A spawned Local Space child with streams and synthetic PID protection. */
function createFakeSpaceChild({ pid = 4242 } = {}) {
  const child = new EventEmitter();
  child.pid = fakePid(pid);
  child.exitCode = null;
  child.signalCode = null;
  child.killed = false;
  child.stdin = new PassThrough();
  child.stdout = new PassThrough();
  child.stderr = new PassThrough();
  child.kill = () => {
    child.killed = true;
    child.exitCode = 0;
    setImmediate(() => child.emit("close", 0, null));
  };
  return child;
}

/** A fake WebContents page covering navigation, reloads, IPC send, and disposal. */
function createFakePage({ loads = [], sent = [] } = {}) {
  const page = new EventEmitter();
  page.destroyed = false;
  page.url = "";
  page.loads = loads;
  page.sent = sent;
  page.reloads = 0;
  page.isDestroyed = () => page.destroyed;
  page.getURL = () => page.url;
  page.setWindowOpenHandler = () => {};
  page.loadURL = async (url) => {
    page.url = url;
    page.loads.push(url);
  };
  page.reload = async () => {
    page.reloads += 1;
  };
  page.send = (...args) => page.sent.push(args);
  page.focus = () => {};
  page.close = () => {
    page.destroyed = true;
  };
  return page;
}

/**
 * Adapts a fetch-shaped responder to the shell's probe transport (`probe`, `send`, `sendSpaceRequest`).
 *
 * The desktop shell signs into `*.localhost` via loopback probe requests because
 * Node `fetch` cannot resolve `*.localhost` on every platform.
 */
function probeFromFetch(fetchImpl) {
  const sendSpaceRequest = async (origin, options = {}) => {
    const response = await fetchImpl(`${origin}${options.path ?? "/"}`, {
      method: options.method ?? "GET",
      headers: options.headers ?? {},
      body: options.body ?? undefined,
    });
    const body = await response.text();
    const setCookie =
      typeof response.headers.getSetCookie === "function"
        ? response.headers.getSetCookie()
        : response.headers.get("set-cookie");
    return {
      status: response.status,
      body,
      headers: setCookie === null ? {} : { "set-cookie": setCookie },
    };
  };
  return {
    sendSpaceRequest,
    send: async (origin, options) => ({ status: (await sendSpaceRequest(origin, options)).status }),
    probe: async (origin, timeout) => (await sendSpaceRequest(origin, { timeout })).status,
  };
}

module.exports = {
  createFakePage,
  createFakeSpaceChild,
  createFakeWindow,
  createRecordingTray,
  createTestShell,
  fakeComputerChild,
  fakePid,
  flush,
  probeFromFetch,
};
