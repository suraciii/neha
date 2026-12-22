// Loads the desktop main process into a vm context for lifecycle tests.
//
// Kept outside the *.test.js files so a subprocess probe can reuse the same
// harness: a regression that spins the event loop must fail a bounded parent
// test instead of hanging the in-process test runner.
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const { EventEmitter } = require("node:events");
const { PassThrough } = require("node:stream");
const vm = require("node:vm");
const childProcess = require("node:child_process");

const source = path.resolve(__dirname, "../../src");

// A fake child has no process behind its pid. Sending a real taskkill or
// process.kill to a synthetic pid can hit an unrelated process that owns the
// number on the runner — on Windows, a concurrently running test-file worker —
// and kill it without a stack. Tests register the pids they invent here, and
// the harness turns termination for those pids into a no-op. Real children
// keep the real kill path. Each test file runs in its own node:test worker.
const fakePids = new Set();

/** Marks a synthetic pid so OS termination for it stays inside the test. */
function fakePid(pid) {
  if (Number.isInteger(pid) && pid > 0) fakePids.add(pid);
  return pid;
}

const realSpawnSync = childProcess.spawnSync;
childProcess.spawnSync = function spawnSync(command, args, options) {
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
  return realSpawnSync.call(this, command, args, options);
};

const realKill = process.kill;
process.kill = function kill(pid, signal) {
  if (fakePids.has(Math.abs(Number(pid)))) return true;
  return realKill.call(process, pid, signal);
};

function flush() {
  return new Promise((resolve) => setImmediate(resolve));
}

/** Publishes the shell's surface as globals for a test that evaluated main.js. */
function exposeMain(context) {
  const published = context.__nehaTestBridge?.published;
  if (!published) throw new Error("main.js did not publish its shell surface");
  const scope = { ...published.extras };
  for (const name of Object.keys(published.ctx ?? {})) {
    Object.defineProperty(scope, name, {
      enumerable: true,
      configurable: true,
      get: () => published.ctx[name],
      set: (value) => {
        published.ctx[name] = value;
      },
    });
  }
  for (const [name, descriptor] of Object.entries(Object.getOwnPropertyDescriptors(scope))) {
    if (Object.hasOwn(context, name)) continue;
    Object.defineProperty(context, name, { configurable: true, enumerable: true, ...descriptor });
  }
}

const FAKE_UI_DIR = path.join(__dirname, "fake-ui");
const homeSettlers = new Map();

function loadMain(t, options = {}) {
  // A test may reopen the same desktop profile by passing `home`; the load
  // that created it owns its removal.
  const ownHome = options.home === undefined;
  const home = options.home ?? fs.mkdtempSync(path.join(os.tmpdir(), "neha-main-lifecycle-"));
  const activeTimeouts = new Set();
  const activeIntervals = new Set();
  const clearTrackedTimers = () => {
    for (const id of activeTimeouts) clearTimeout(id);
    activeTimeouts.clear();
    for (const id of activeIntervals) clearInterval(id);
    activeIntervals.clear();
  };
  let context = null;
  let settled = false;
  async function settleBackgroundWork() {
    if (settled) return;
    settled = true;
    clearTrackedTimers();
    let pending = [];
    if (context !== null) {
      try {
        pending = vm.runInContext(
          `(() => {
            quitting = true;
            const waits = [];
            if (typeof pairingSessions !== "undefined") {
              for (const session of pairingSessions) {
                session.cancelled = true;
                session.abort?.abort();
                if (session.done) waits.push(session.done);
              }
            }
            if (typeof computerControllers !== "undefined") {
              for (const controller of computerControllers.values()) {
                if (controller.restartTimer !== undefined) {
                  clearTimeout(controller.restartTimer);
                  controller.restartTimer = undefined;
                }
                controller.watcher?.abort?.();
              }
            }
            if (typeof driverTask !== "undefined" && driverTask) {
              waits.push(driverTask);
            }
            if (typeof cancelOfficeRuntime === "function") cancelOfficeRuntime();
            if (typeof officeTask !== "undefined" && officeTask) {
              waits.push(officeTask);
            }
            return waits;
          })()`,
          context,
        );
      } catch {
        // A test may stub or partially initialize the VM context.
      }
    }
    if (pending.length > 0) {
      let guard;
      await Promise.race([
        Promise.allSettled(pending),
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

  // Registered right after creating `home` so a throw during `main.js`
  // evaluation still clears timers and deletes the temporary profile.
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
    const id = setTimeout(() => {
      activeTimeouts.delete(id);
      fn(...args);
    }, delay);
    activeTimeouts.add(id);
    return id;
  };
  const trackedClearTimeout = (id) => {
    activeTimeouts.delete(id);
    clearTimeout(id);
  };
  const trackedSetInterval = (fn, delay, ...args) => {
    const id = setInterval(fn, delay, ...args);
    activeIntervals.add(id);
    return id;
  };
  const trackedClearInterval = (id) => {
    activeIntervals.delete(id);
    clearInterval(id);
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
  // The Local Space ticket directory follows the standard config directory;
  // keep it inside the test home and return it so tests can write tickets.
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
  // Electron's native Notification only prepares a notice when constructed;
  // the test shell records both construction and `show()`.
  class FakeNotification {
    constructor(options) {
      this.options = options;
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
  const electron = {
    app: {
      isPackaged: false,
      getVersion: () => "0.0.0",
      // Electron always exposes the OS language readers; default them to
      // English so cases that do not stub a language stay independent of the
      // host machine's locale and time zone.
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
    BrowserWindow: class {},
    WebContentsView: options.WebContentsView ?? class {},
    Tray: options.Tray,
    dialog: {
      showErrorBox: (title, message) => errors.push({ title, message }),
      showMessageBox: async (windowOrOptions, maybeOptions) => {
        const options = maybeOptions ?? windowOrOptions;
        dialogs.push(options);
        const response =
          typeof dialogResponse === "function" ? await dialogResponse(options) : dialogResponse;
        return {
          response,
        };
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
          remove: async (url, name) => {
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
  for (const cookie of options.cookies ?? []) sessionCookies.push({ ...cookie });
  const logLines = [];
  const logs = {
    configure: () => ({
      info: (...args) => logLines.push(args.map(String).join(" ")),
      scope: () => ({ error: (...args) => logLines.push(args.map(String).join(" ")) }),
    }),
    redactText: String,
    redactUrl: String,
    logFile: () => path.join(home, "neha-desktop.log"),
    tail: () => "",
  };
  // The shell's pairing reads go through the real `spawnSync`; a test that
  // intercepts the daemon spawn still gets it.
  const childProcess = {
    spawnSync: require("node:child_process").spawnSync,
    ...(options.childProcess ?? require("node:child_process")),
  };
  const fileSystem = options.fs ?? fs;
  context = vm.createContext({
    // The shell publishes its surface for the lifecycle tests, which evaluate
    // main.js in this context and reach the shell by name.
    __nehaTestBridge: {},
    require(name) {
      if (name === "electron") return electron;
      if (name === "./logs") return logs;
      if (name === "node:child_process") return childProcess;
      if (name === "node:fs") return fileSystem;
      if (options.modules?.[name]) return options.modules[name];
      if (name.startsWith("./")) return require(path.join(source, name.slice(2)));
      return require(name);
    },
    __dirname: source,
    process: {
      // The private pairing commands go through the bundled CLI. Tests that
      // intercept the daemon spawn still need those reads, which must not
      // depend on a locally built Rust binary.
      env: {
        // Most lifecycle tests assert the production `Neha` shell surface;
        // pass `flavor: undefined` or `"dev"` to exercise the unpackaged Dev default.
        ...(options.flavor === undefined && !Object.hasOwn(options, "flavor")
          ? { NEHA_DESKTOP_FLAVOR: "stable" }
          : options.flavor
            ? { NEHA_DESKTOP_FLAVOR: options.flavor }
            : {}),
        NEHA_DESKTOP_HOME: home,
        NEHA_BIN: path.join(__dirname, "fake-neha.js"),
        NEHA_UI_DIR: FAKE_UI_DIR,
        // New Workspaces live under the test profile, never the developer's
        // own `~/.neha`.
        NEHA_WORKSPACE_BASE: path.join(home, "workspaces"),
        // Unit tests stay off live uv/Python downloads unless a test opts into
        // the office runtime installer with a local fixture.
        NEHA_OFFICE_RUNTIME: "0",
        NEHA_OFFICE_RUNTIME_ROOT: path.join(home, "office-runtime"),
        XDG_CONFIG_HOME: configHome,
        LOCALAPPDATA: configHome,
        APPDATA: configHome,
      },
      pid: process.pid,
      platform: process.platform,
      stdout: {
        write(chunk) {
          stdoutWrites.push(String(chunk));
        },
      },
      stderr: { write() {} },
    },
    console: { error() {} },
    URL,
    Response,
    AbortController,
    AbortSignal,
    fetch: options.fetch ?? fetch,
    TextDecoder,
    Date,
    setTimeout: options.timers?.setTimeout ?? trackedSetTimeout,
    clearTimeout: options.timers?.clearTimeout ?? trackedClearTimeout,
    setInterval: options.timers?.setInterval ?? trackedSetInterval,
    clearInterval: options.timers?.clearInterval ?? trackedClearInterval,
    setImmediate,
  });
  vm.runInContext(fs.readFileSync(path.join(source, "main.js"), "utf8"), context);
  exposeMain(context);
  // Keep unit tests off live GitHub/npm driver downloads unless a test
  // explicitly opts into the driver installer with a local fixture.
  if (!options.allowDriverInstall) {
    vm.runInContext("installDriver = () => {};", context);
  }

  return {
    context,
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
    electron,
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

/** A spawned Local Computer with streams but no real process behind it. */
function fakeComputerChild({ pid, exitCode = null, spawn = true } = {}) {
  fakePid(pid);
  const child = new EventEmitter();
  child.pid = pid;
  child.exitCode = exitCode;
  child.signalCode = null;
  child.killed = false;
  child.stdin = new PassThrough();
  child.stdout = new PassThrough();
  child.stderr = new PassThrough();
  child.kill = () => {
    child.killed = true;
  };
  // A real child emits `spawn` after a successful launch; the shell waits for
  // that event before it calls a pairing transaction connected.
  if (spawn) setImmediate(() => child.emit("spawn"));
  return child;
}

module.exports = { exposeMain, fakeComputerChild, fakePid, flush, loadMain };
