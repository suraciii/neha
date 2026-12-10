// The shell must load as a real CommonJS module, not only as the script the VM
// lifecycle tests evaluate. In a real module require, top-level function
// declarations are module bindings rather than globals, so this test seeds a
// mocked `electron` (and the two I/O-heavy neighbours) in the require cache and
// boots the shell through its real startup path.
const assert = require("node:assert/strict");
const { EventEmitter } = require("node:events");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const { test } = require("node:test");

const SOURCE = path.join(__dirname, "../src");
const { CHANNELS } = require("../src/ipc-channels");

function stubModule(id, exports) {
  const resolved = require.resolve(id);
  require.cache[resolved] = { id: resolved, filename: resolved, loaded: true, exports };
}

function fakeElectron(home, calls) {
  class FakeWindow extends EventEmitter {
    constructor(options) {
      super();
      this.options = options;
      this.title = options.title ?? "";
      this.contentView = {
        addChildView: () => {},
        removeChildView: () => {},
      };
      calls.windows.push(this);
    }
    getContentSize() {
      return [1200, 800];
    }
    setTitle(title) {
      this.title = title;
    }
    show() {}
    hide() {}
    focus() {}
    restore() {}
    isDestroyed() {
      return false;
    }
    isMinimized() {
      return false;
    }
  }

  class FakeView {
    constructor(options) {
      this.options = options;
      this.webContents = new EventEmitter();
      Object.assign(this.webContents, {
        setWindowOpenHandler: () => {},
        loadURL: async (url) => {
          calls.loaded.push(url);
        },
        focus: () => {},
        isDestroyed: () => false,
        send: () => {},
        close: () => {},
        getURL: () => "",
        capturePage: async () => ({ toPNG: () => Buffer.alloc(0) }),
        setBackgroundColor: () => {},
      });
      calls.views.push(this);
    }
    setBounds(bounds) {
      this.bounds = bounds;
    }
  }

  class FakeTray {
    constructor(icon) {
      this.icon = icon;
    }
    setToolTip() {}
    setContextMenu() {}
    on() {}
    destroy() {}
    update() {}
  }

  return {
    app: {
      isPackaged: false,
      getVersion: () => "0.0.0",
      getPath: () => home,
      setPath: () => {},
      requestSingleInstanceLock: () => true,
      on: () => {},
      once: () => {},
      whenReady: () => ({
        then: (callback) => {
          calls.ready = callback;
          return { catch: () => {} };
        },
      }),
      quit: () => {},
      exit: () => {},
      focus: () => {},
    },
    BrowserWindow: FakeWindow,
    WebContentsView: FakeView,
    Tray: FakeTray,
    Menu: {
      buildFromTemplate: (template) => template,
      setApplicationMenu: (menu) => {
        calls.menu = menu;
      },
    },
    dialog: {
      showErrorBox: () => {},
      showMessageBox: async () => ({ response: 1 }),
    },
    ipcMain: {
      handle: (name, handler) => calls.handlers.set(name, handler),
    },
    net: { fetch: async () => new Response("Not found", { status: 404 }) },
    protocol: {
      registerSchemesAsPrivileged: () => {},
      handle: (scheme) => calls.protocols.push(scheme),
    },
    session: {
      defaultSession: {
        cookies: { get: async () => [], remove: async () => {} },
        setPermissionRequestHandler: () => {},
        fetch: async () => new Response("{}", { status: 200 }),
      },
    },
    shell: { openExternal: async () => {}, openPath: async () => {} },
  };
}

test("the shell starts through a real CommonJS require", async (t) => {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "neha-require-main-"));
  const previousHome = process.env.NEHA_DESKTOP_HOME;
  const previousBin = process.env.NEHA_BIN;
  process.env.NEHA_DESKTOP_HOME = home;
  // A missing CLI would still be handled; point it at a path that exists so the
  // startup pairing prefetch answers instead of failing to spawn.
  process.env.NEHA_BIN = process.execPath;
  t.after(() => {
    if (previousHome === undefined) delete process.env.NEHA_DESKTOP_HOME;
    else process.env.NEHA_DESKTOP_HOME = previousHome;
    if (previousBin === undefined) delete process.env.NEHA_BIN;
    else process.env.NEHA_BIN = previousBin;
    fs.rmSync(home, { recursive: true, force: true });
    for (const id of [
      "../src/main.js",
      "../src/logs",
      "../src/updater",
    ]) {
      delete require.cache[require.resolve(id)];
    }
    delete require.cache[require.resolve("electron")];
  });

  const calls = { windows: [], views: [], loaded: [], protocols: [], handlers: new Map() };
  stubModule("../src/logs", {
    configure: () => ({ info: () => {}, scope: () => ({ error: () => {} }) }),
    redactText: String,
    redactUrl: String,
    logFile: () => path.join(home, "neha-desktop.log"),
    tail: () => "",
  });
  stubModule("../src/updater", {
    createDesktopUpdater: () => ({
      subscribe() {},
      start() {},
      stop() {},
      getState: () => null,
    }),
  });
  stubModule("electron", fakeElectron(home, calls));

  // The load itself is the first assertion: a shell function bound to something
  // that does not exist in a real module would throw only when startup uses it.
  require(path.join(SOURCE, "main.js"));
  assert.equal(typeof calls.ready, "function", "the shell asked to start");
  await calls.ready();

  assert.deepEqual(calls.protocols, ["neha"], "the trusted ui:// scheme is installed");
  assert.equal(calls.windows.length, 1, "the shell created its window");
  const declared = new Set(Object.values(CHANNELS));
  // 24 channels are invoked by a page; the other five are events the main
  // process sends, so they never reach ipcMain.handle.
  assert.equal(calls.handlers.size, 24, "every invoked channel is registered");
  for (const name of calls.handlers.keys()) {
    assert.ok(declared.has(name), `${name} is declared in ipc-channels.js`);
  }
  assert.ok(calls.handlers.has(CHANNELS.localComputerConnect));
  assert.ok(calls.handlers.has(CHANNELS.updaterState));
  assert.ok(
    calls.loaded.some((url) => url === "neha://ui/desktop.html"),
    "the launcher page was loaded",
  );
});
