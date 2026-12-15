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
    if (Object.prototype.hasOwnProperty.call(context, name)) continue;
    Object.defineProperty(context, name, { configurable: true, enumerable: true, ...descriptor });
  }
}

function loadMain(t, options = {}) {
  // A test may reopen the same desktop profile by passing `home`; the load
  // that created it owns its removal.
  const home = options.home ?? fs.mkdtempSync(path.join(os.tmpdir(), "neha-main-lifecycle-"));
  // A background pairing transaction can still write into the home while the
  // test ends; retry the removal instead of failing the test on that race.
  if (options.home === undefined) {
    t.after(() => fs.rmSync(home, { recursive: true, force: true, maxRetries: 10, retryDelay: 50 }));
  }
  // The shell starts the Local Space only after finding the three client
  // entry points. A test must not depend on a built `ui/dist`, so it points
  // the shell at its own minimal client directory.
  const ui = fs.mkdtempSync(path.join(os.tmpdir(), "neha-ui-"));
  for (const file of ["index.html", "desktop.html", "spaces.html"]) {
    fs.writeFileSync(path.join(ui, file), "");
  }
  t.after(() => fs.rmSync(ui, { recursive: true, force: true }));
  const handlers = new Map();
  const ipc = new Map();
  const dialogs = [];
  const openDialogs = [];
  const errors = [];
  const notifications = [];
  let menu = null;
  let dialogResponse = options.dialogResponse ?? 0;
  let openDialogResult = options.openDialogResult ?? { canceled: true, filePaths: [] };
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
      requestSingleInstanceLock: () => true,
      on: (name, handler) => handlers.set(name, handler),
      once: () => {},
      removeListener: () => {},
      whenReady: () => ({
        then: (callback) => {
          options.onReady?.(callback);
          return { catch: () => {} };
        },
      }),
      getPath: () => home,
      setPath: () => {},
      quit: () => {
        let prevented = false;
        handlers.get("before-quit")?.({ preventDefault: () => { prevented = true; } });
        if (!prevented) quitCalls += 1;
      },
      exit: () => {},
    },
    BrowserWindow: class {},
    WebContentsView: class {},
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
    },
    ipcMain: { handle: (name, handler) => ipc.set(name, handler) },
    Menu: {
      buildFromTemplate: (value) => value,
      setApplicationMenu: (value) => { menu = value; },
    },
    net: { fetch: async () => new Response("Not found", { status: 404 }) },
    powerSaveBlocker: options.powerSaveBlocker,
    Notification: options.Notification ?? FakeNotification,
    protocol: { registerSchemesAsPrivileged: () => {}, handle: () => {} },
    session: {
      defaultSession: {
        cookies: { get: async () => [], remove: async () => {} },
      },
    },
    shell: { openExternal: async () => {}, openPath: async () => {} },
  };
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
  const context = vm.createContext({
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
        NEHA_DESKTOP_HOME: home,
        NEHA_BIN: path.join(__dirname, "fake-neha.js"),
        NEHA_UI_DIR: ui,
      },
      pid: process.pid,
      platform: process.platform,
      stdout: { write() {} },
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
    setTimeout: options.timers?.setTimeout ?? setTimeout,
    clearTimeout: options.timers?.clearTimeout ?? clearTimeout,
    setInterval: options.timers?.setInterval ?? setInterval,
    clearInterval: options.timers?.clearInterval ?? clearInterval,
    setImmediate,
  });
  vm.runInContext(fs.readFileSync(path.join(source, "main.js"), "utf8"), context);
  exposeMain(context);
  return {
    context,
    handlers,
    ipc,
    dialogs,
    openDialogs,
    errors,
    logLines,
    notifications,
    home,
    menu: () => menu,
    setDialogResponse(value) {
      dialogResponse = value;
    },
    setOpenDialogResult(value) {
      openDialogResult = value;
    },
    electron,
    quitCalls: () => quitCalls,
    cleanup() {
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
  child.kill = () => { child.killed = true; };
  // A real child emits `spawn` after a successful launch; the shell waits for
  // that event before it calls a pairing transaction connected.
  if (spawn) setImmediate(() => child.emit("spawn"));
  return child;
}

module.exports = { exposeMain, fakeComputerChild, fakePid, flush, loadMain };
