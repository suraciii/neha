// The shell must load as a real CommonJS module, not only as the script the VM
// lifecycle tests evaluate. In a real module require, top-level function
// declarations are module bindings rather than globals, so this test seeds a
// mocked `electron` (and the two I/O-heavy neighbours) in the require cache and
// boots the shell through its real startup path.
const assert = require("node:assert/strict");
const { EventEmitter } = require("node:events");
const fs = require("node:fs");
const http = require("node:http");
const os = require("node:os");
const path = require("node:path");
const { test } = require("node:test");

const SOURCE = path.join(__dirname, "../src");
const { CHANNELS } = require("../src/ipc-channels");

function stubModule(id, exports) {
  const resolved = require.resolve(id);
  require.cache[resolved] = { id: resolved, filename: resolved, loaded: true, exports };
}

function fakeElectron(home, calls, options = {}) {
  class FakeWindow extends EventEmitter {
    constructor(windowOptions) {
      super();
      this.options = windowOptions;
      this.title = windowOptions.title ?? "";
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
    constructor(viewOptions) {
      this.options = viewOptions;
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
      on: (name, handler) => calls.appHandlers.set(name, handler),
      once: () => {},
      whenReady: () => ({
        // biome-ignore lint/suspicious/noThenProperty: test fake mirrors Electron's thenable whenReady.
        then: (callback) => {
          calls.ready = callback;
          return { catch: () => {} };
        },
      }),
      quit: () => {
        calls.quitCount += 1;
        calls.onQuit?.();
      },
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
      showMessageBox: async () => ({ response: options.dialogResponse ?? 1 }),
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
        cookies: {
          get: async () => options.cookies ?? [],
          remove: async () => {},
        },
        setPermissionRequestHandler: () => {},
        setPermissionCheckHandler: () => {},
        fetch: async () => new Response("{}", { status: 200 }),
      },
    },
    shell: { openExternal: async () => {}, openPath: async () => {} },
  };
}

function loadShell(t, env) {
  const { electronOptions, NEHA_DESKTOP_HOME, ...environment } = env;
  const ownHome = NEHA_DESKTOP_HOME === undefined;
  const home = NEHA_DESKTOP_HOME ?? fs.mkdtempSync(path.join(os.tmpdir(), "neha-require-main-"));
  const previous = {};
  for (const [name, value] of Object.entries({
    // New Workspaces live under the test profile, never the developer's ~/.neha.
    NEHA_WORKSPACE_BASE: path.join(home, "workspaces"),
    ...environment,
    NEHA_DESKTOP_HOME: home,
  })) {
    previous[name] = process.env[name];
    process.env[name] = value;
  }
  const calls = {
    appHandlers: new Map(),
    windows: [],
    views: [],
    loaded: [],
    protocols: [],
    handlers: new Map(),
    quitCount: 0,
    onQuit: null,
  };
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
      consumeLibraryQuit: () => null,
    }),
  });
  stubModule("electron", fakeElectron(home, calls, electronOptions));

  t.after(async () => {
    try {
      const beforeQuit = calls.appHandlers.get("before-quit");
      if (beforeQuit && calls.quitCount === 0) {
        let guard;
        const done = new Promise((resolve) => {
          calls.onQuit = resolve;
          guard = setTimeout(resolve, 2000);
          guard.unref();
        });
        try {
          beforeQuit({ preventDefault() {} });
          await done;
        } finally {
          clearTimeout(guard);
          calls.onQuit = null;
        }
      }
    } finally {
      for (const [name, value] of Object.entries(previous)) {
        if (value === undefined) delete process.env[name];
        else process.env[name] = value;
      }
      for (const id of ["../src/main.js", "../src/logs", "../src/updater"]) {
        delete require.cache[require.resolve(id)];
      }
      delete require.cache[require.resolve("electron")];
      if (ownHome) {
        fs.rmSync(home, { recursive: true, force: true, maxRetries: 10, retryDelay: 50 });
      }
    }
  });

  require(path.join(SOURCE, "main.js"));
  return { calls, home, previous };
}

function findTicket(root) {
  for (const entry of fs.readdirSync(root, { withFileTypes: true })) {
    const full = path.join(root, entry.name);
    if (entry.isDirectory()) {
      const found = findTicket(full);
      if (found !== null) return found;
    } else if (entry.name === "local-computer.ticket") {
      return full;
    }
  }
  return null;
}

async function until(check, message, timeoutMs = 10_000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (check()) return;
    await new Promise((resolve) => setTimeout(resolve, 10));
  }
  throw new Error(message);
}

test("the shell starts through a real CommonJS require", async (t) => {
  const { calls } = loadShell(t, { NEHA_BIN: process.execPath });
  assert.equal(typeof calls.ready, "function", "the shell asked to start");
  await calls.ready();

  assert.deepEqual(calls.protocols, ["neha"], "the trusted ui:// scheme is installed");
  assert.equal(calls.windows.length, 1, "the shell created its main window");
  const declared = new Set(Object.values(CHANNELS));
  // 52 channels are invoked by a page; the remaining channels are events the
  // main process sends, so they never reach ipcMain.handle.
  assert.equal(calls.handlers.size, 52, "every invoked channel is registered");
  for (const name of calls.handlers.keys()) {
    assert.ok(declared.has(name), `${name} is declared in ipc-channels.js`);
  }
  assert.ok(calls.handlers.has(CHANNELS.localComputerConnect));
  assert.ok(calls.handlers.has(CHANNELS.localComputerRetry));
  assert.ok(calls.handlers.has(CHANNELS.localComputerStatus));
  assert.ok(calls.handlers.has(CHANNELS.pickLocalFolder));
  assert.ok(calls.handlers.has(CHANNELS.verifyDroppedFile));
  assert.ok(calls.handlers.has(CHANNELS.saveSpaceExportAs));
  assert.ok(calls.handlers.has(CHANNELS.saveChatExportAs));
  assert.ok(calls.handlers.has(CHANNELS.updaterState));
  assert.ok(calls.handlers.has(CHANNELS.remoteAccess));
  assert.ok(calls.handlers.has(CHANNELS.remoteAccessSet));
  assert.ok(calls.handlers.has(CHANNELS.remoteAccessTest));
  assert.ok(calls.handlers.has(CHANNELS.remoteAccessShowPairing));
  assert.ok(calls.handlers.has(CHANNELS.spaceOpenRemoteAccess));
  assert.ok(calls.handlers.has(CHANNELS.getPreferences));
  assert.ok(calls.handlers.has(CHANNELS.setLocale));
  assert.ok(calls.handlers.has(CHANNELS.setTimeZone));
  assert.ok(calls.handlers.has(CHANNELS.errorRetry));
  assert.ok(calls.handlers.has(CHANNELS.errorOpenLauncher));
  assert.ok(
    calls.loaded.some((url) => url === "neha://ui/desktop.html"),
    "the launcher page was loaded",
  );
});

test("the real module pairs the Local Space and writes the ticket it received", async (t) => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "neha-pairing-"));
  let server = null;
  let previousFetch;
  let cleanupRegistered = false;
  const registerCleanup = () => {
    if (cleanupRegistered) return;
    cleanupRegistered = true;
    t.after(() => {
      if (previousFetch !== undefined) globalThis.fetch = previousFetch;
      server?.close();
      fs.rmSync(root, { recursive: true, force: true, maxRetries: 10, retryDelay: 50 });
    });
  };
  let calls;
  let config;
  let marker;
  let canonical;
  try {
    const home = path.join(root, "home");
    const ui = path.join(root, "ui");
    config = path.join(root, "config");
    const workspace = path.join(root, "workspace");
    for (const dir of [home, ui, config, workspace]) fs.mkdirSync(dir, { recursive: true });
    for (const page of ["index.html", "desktop.html", "spaces.html"]) {
      fs.writeFileSync(path.join(ui, page), "<!doctype html>");
    }
    marker = path.join(root, "pair-calls.txt");
    const script = path.join(root, "fake-neha.js");
    fs.writeFileSync(
      script,
      `#!/usr/bin/env node
const fs = require("node:fs");
const args = process.argv.slice(2);
if (args[0] === "serve") {
  console.log("Neha is listening on " + process.env.FAKE_SPACE_URL);
  // Stay alive until the launcher tears down the Space so slow CI runs never
  // see the fake child exit early before pairing finishes, with a bounded cap
  // so an unexpected crash cannot leave an orphan process behind.
  const keepAlive = setTimeout(() => process.exit(0), 60_000);
  const shutdown = () => {
    clearTimeout(keepAlive);
    process.exit(0);
  };
  process.on("SIGTERM", shutdown);
  process.on("SIGINT", shutdown);
} else if (args[0] === "computer" && args[1] === "pairings") {
  process.stdout.write(JSON.stringify({ version: 2, spaces: [] }));
} else if (args[0] === "computer" && args[1] === "pair") {
  fs.appendFileSync(process.env.FAKE_PAIR_LOG, args.join(" ") + "\\n");
  process.exit(0);
} else {
  process.exit(0);
}
`,
      { mode: 0o755 },
    );
    fs.writeFileSync(
      path.join(home, "desktop-space.json"),
      JSON.stringify({
        version: 3,
        local: { localComputer: true },
        remotes: [],
        last: "local",
      }),
    );

    let canonicalHost = "";
    let canonicalOrigin = "";
    server = http.createServer((request, response) => {
      // Match the unified Host router (`dispatch.rs`): any loopback request that
      // does not carry the Space's canonical `*.localhost` Host receives 307.
      if (request.headers.host !== canonicalHost) {
        response.writeHead(307, { location: `${canonicalOrigin}${request.url}` });
        response.end();
        return;
      }
      if (request.method === "POST" && request.url === "/api/computer/ticket") {
        assert.equal(request.headers.authorization, "Bearer session-cookie");
        response.writeHead(200, { "content-type": "application/json" });
        response.end(JSON.stringify({ ticket: "ticket-from-space" }));
        return;
      }
      response.writeHead(404);
      response.end();
    });
    await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
    const port = server.address().port;
    const loopback = `http://127.0.0.1:${port}`;
    canonical = `http://neha-abc.localhost:${port}`;
    canonicalOrigin = canonical;
    canonicalHost = new URL(canonical).host;

    previousFetch = globalThis.fetch;
    globalThis.fetch = async (url) => {
      if (String(url).startsWith(loopback)) {
        return new Response(null, { status: 302, headers: { location: `${canonical}/` } });
      }
      return new Response("Not found", { status: 404 });
    };
    ({ calls } = loadShell(t, {
      NEHA_DESKTOP_HOME: home,
      NEHA_BIN: script,
      NEHA_UI_DIR: ui,
      NEHA_HOME: path.join(home, "space"),
      FAKE_SPACE_URL: loopback,
      FAKE_PAIR_LOG: marker,
      XDG_CONFIG_HOME: config,
      LOCALAPPDATA: config,
      // The launcher asks for a pairing only after the native consent dialog.
      electronOptions: {
        cookies: [{ name: "neha_host", value: "session-cookie" }],
        dialogResponse: 1,
      },
    }));
  } finally {
    // Registered after `loadShell`'s `t.after` (and still runs if setup throws
    // earlier) so `before-quit` quiesces background work before `root` is removed.
    registerCleanup();
  }
  await calls.ready();

  let ticket = null;
  await until(() => {
    ticket = findTicket(config);
    return ticket !== null;
  }, "the pairing ticket was written");
  assert.deepEqual(JSON.parse(fs.readFileSync(ticket, "utf8")), {
    ticket: "ticket-from-space",
    url: canonical,
  });
  await until(() => fs.existsSync(marker), "the pairing CLI ran");
  assert.match(fs.readFileSync(marker, "utf8"), /computer pair .*--ticket-file/);
});
