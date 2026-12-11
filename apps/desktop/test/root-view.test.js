const assert = require("node:assert/strict");
const { EventEmitter } = require("node:events");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const { test } = require("node:test");
const vm = require("node:vm");

const selection = require("../src/selection");

const FAKE_CLI = path.join(__dirname, "support", "fake-neha.js");
const SPACE = "https://acme.example.com";
const ROOT = "https://example.com";
const LOGIN = `${ROOT}/login?space=space-123`;
const HANDOFF = `${SPACE}/__auth?code=one-time`;
const FAILED_HANDOFF = `${SPACE}/__auth?note=hidden&%63ode=one-time`;

function menuItem(menu, label) {
  for (const item of menu) {
    if (item.label === label) return item;
    if (Array.isArray(item.submenu)) {
      const found = menuItem(item.submenu, label);
      if (found) return found;
    }
  }
  return null;
}

function fakeContents(onLoad) {
  const contents = new EventEmitter();
  contents.url = "";
  contents.loads = [];
  contents.referrers = [];
  contents.sent = [];
  contents.destroyed = false;
  contents.setWindowOpenHandler = () => {};
  contents.getURL = () => contents.url;
  contents.isDestroyed = () => contents.destroyed;
  contents.loadURL = async (url, options) => {
    contents.url = url;
    contents.loads.push(url);
    contents.referrers.push(options?.httpReferrer ?? null);
    return onLoad?.(contents, url, options);
  };
  contents.send = (...args) => contents.sent.push(args);
  contents.mainFrame = {
    get url() {
      return contents.url || "neha://ui/desktop.html";
    },
    processId: 1,
    routingId: 1,
    isDestroyed: () => contents.destroyed,
  };
  contents.focus = () => {};
  contents.close = () => {
    contents.destroyed = true;
    contents.emit("destroyed");
  };
  return contents;
}

function fakeView(onLoad) {
  const view = new EventEmitter();
  view.webContents = fakeContents(onLoad);
  view.setBounds = () => {};
  view.setBackgroundColor = () => {};
  return view;
}

async function flush() {
  await new Promise((resolve) => setImmediate(resolve));
}

test("a Space sign-in moves through an independent root view and returns without saving the code", async (t) => {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "neha-root-view-"));
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  const modelFile = path.join(home, "desktop-space.json");
  fs.writeFileSync(
    modelFile,
    JSON.stringify({
      version: 3,
      remotes: [{ url: `${SPACE}/` }],
      last: SPACE,
    }),
  );
  const views = [];
  const ipc = new Map();
  const fetches = [];
  const logLines = [];
  let menu = [];
  let windowTitle = "";
  let now = 20_000;
  let startup;
  const children = [];
  const contentView = {
    addChildView: (view) => {
      if (!children.includes(view)) children.push(view);
    },
    removeChildView: (view) => {
      const index = children.indexOf(view);
      if (index >= 0) children.splice(index, 1);
    },
  };
  const defaultSession = {
    setPermissionRequestHandler: () => {},
    cookies: { get: async () => [], remove: async () => {} },
    fetch: async (url) => {
      fetches.push(url);
      return new Response(JSON.stringify({ spaces: [] }), {
        status: 200,
        headers: { "content-type": "application/json" },
      });
    },
  };
  const electron = {
    app: {
      isPackaged: false,
      requestSingleInstanceLock: () => true,
      on: () => {},
      whenReady: () => ({
        then: (callback) => {
          startup = Promise.resolve().then(callback);
          return startup;
        },
      }),
      getPath: () => home,
      setPath: () => {},
      quit: () => {},
      exit: () => {},
    },
    BrowserWindow: class {
      constructor() {
        this.contentView = contentView;
      }
      on() {}
      isDestroyed() {
        return false;
      }
      isMinimized() {
        return false;
      }
      restore() {}
      show() {}
      focus() {}
      hide() {}
      getContentSize() {
        return [1200, 800];
      }
      setTitle(title) {
        windowTitle = title;
      }
    },
    WebContentsView: class {
      constructor(options) {
        this.options = options;
        const view = fakeView((contents, url, options) => {
          if (url === FAILED_HANDOFF) {
            assert.equal(options?.httpReferrer, `${ROOT}/`);
            throw new Error(`load failed at ${url}`);
          }
          if (url === LOGIN) {
            const aborted = new Error("the root client replaced its login URL");
            aborted.code = "ERR_ABORTED";
            throw aborted;
          }
          if (url !== `${SPACE}/`) return;
          let prevented = false;
          contents.emit("will-redirect", { preventDefault: () => (prevented = true) }, LOGIN);
          assert.equal(prevented, true, "the Space view must not load the root sign-in");
          throw new Error("the redirect was prevented");
        });
        view.options = options;
        this.webContents = view.webContents;
        this.setBounds = view.setBounds;
        this.setBackgroundColor = view.setBackgroundColor;
        views.push(this);
      }
    },
    dialog: { showErrorBox: () => {} },
    ipcMain: { handle: (name, handler) => ipc.set(name, handler) },
    Menu: {
      buildFromTemplate: (template) => template,
      setApplicationMenu: (template) => (menu = template),
    },
    net: { fetch: async () => new Response("Not found", { status: 404 }) },
    protocol: { registerSchemesAsPrivileged: () => {}, handle: () => {} },
    session: { defaultSession },
    shell: { openExternal: async () => {}, openPath: async () => {} },
  };
  const logs = {
    configure: () => ({
      info: (...args) => logLines.push(args.map(String).join(" ")),
      scope: () => ({ error: () => {} }),
    }),
    redactText: String,
    redactUrl: (value) => new URL(value).origin,
    logFile: () => path.join(home, "neha-desktop.log"),
    tail: () => "",
  };
  class Clock extends Date {
    static now() {
      return now;
    }
  }
  const source = fs.readFileSync(path.join(__dirname, "../src/main.js"), "utf8");
  vm.runInNewContext(source, {
    require: (name) => {
      if (name === "electron") return electron;
      if (name === "./selection") return selection;
      if (name === "./logs") return logs;
      if (name.startsWith("./")) return require(`../src/${name.slice(2)}`);
      return require(name);
    },
    __dirname: path.join(__dirname, "../src"),
    process: {
      // The shell reads pairing tables through the CLI; CI has no Rust build.
      env: { NEHA_DESKTOP_HOME: home, NEHA_COMPUTER_HOME: path.join(home, "cli"), NEHA_BIN: FAKE_CLI },
      platform: process.platform,
      stdout: { write: () => {} },
      stderr: { write: () => {} },
    },
    console: { error: () => {} },
    URL,
    Response,
    AbortSignal,
    TextDecoder,
    Date: Clock,
    setTimeout,
    clearTimeout,
  });
  await startup;

  const rootView = views.find((view) =>
    view.options.webPreferences.additionalArguments.includes("--neha-root"),
  );
  const spaceView = views.find((view) =>
    view.options.webPreferences.additionalArguments.includes("--neha-space"),
  );
  assert.ok(rootView, "the root sign-in gets its own view");
  assert.ok(spaceView, "the Space keeps its own view");
  assert.equal(rootView.options.webPreferences.session, defaultSession);
  assert.equal(spaceView.options.webPreferences.session, defaultSession);
  assert.equal(rootView.webContents.url, LOGIN);
  assert.equal(windowTitle, "Your Spaces — Neha");
  assert.equal(children.includes(rootView), true);
  assert.equal(children.includes(spaceView), false);
  assert.equal(
    views.some((view) => view.webContents.loads.includes("neha://ui/desktop.html")),
    false,
    "an aborted same-document root load does not fall back to the launcher",
  );

  let saved = JSON.parse(fs.readFileSync(modelFile, "utf8"));
  assert.equal(saved.last, SPACE, "the root never becomes the last Space");
  assert.deepEqual(saved.roots, [ROOT]);
  assert.equal(saved.remotes.length, 1);
  assert.equal(await ipc.get("desktop:hosted-root")({ sender: rootView.webContents }), null);
  assert.equal(await ipc.get("desktop:local-computer-id")({ sender: rootView.webContents }), null);
  for (const sender of [rootView.webContents, spaceView.webContents]) {
    assert.equal(await ipc.get("updater:state")({ sender }), null);
    assert.equal((await ipc.get("updater:check")({ sender })).ok, false);
    assert.equal((await ipc.get("updater:install")({ sender }, { confirmed: true })).ok, false);
    assert.equal((await ipc.get("updater:dismiss")({ sender })).ok, false);
    assert.equal((await ipc.get("updater:release-notes")({ sender })).ok, false);
  }
  const computerDir = path.join(home, "cli");
  fs.mkdirSync(computerDir, { recursive: true });
  fs.writeFileSync(
    path.join(computerDir, "computer.json"),
    JSON.stringify({
      space_url: SPACE,
      computer: "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b",
      token: "never expose this",
      workspace: path.join(home, "workspace-cli"),
    }),
  );
  const rootList = await ipc.get("desktop:spaces-list")({ sender: rootView.webContents });
  assert.equal(rootList.spaces.length, 0);
  assert.equal(rootList.last, null);

  let prevented = false;
  rootView.webContents.emit(
    "will-navigate",
    { preventDefault: () => (prevented = true) },
    HANDOFF,
  );
  assert.equal(prevented, true, "the root view must not load the handoff itself");
  await flush();

  assert.equal(spaceView.webContents.url, HANDOFF);
  assert.equal(spaceView.webContents.referrers.at(-1), `${ROOT}/`);
  assert.equal(windowTitle, "acme.example.com — Neha");
  assert.equal(children.includes(spaceView), true);
  assert.equal(children.includes(rootView), false);
  saved = JSON.parse(fs.readFileSync(modelFile, "utf8"));
  assert.equal(saved.remotes[0].url, `${SPACE}/`);
  assert.equal(JSON.stringify(saved).includes("one-time"), false);
  assert.equal(fetches.length, 1, "returning from the root syncs the catalog");
  assert.equal(await ipc.get("desktop:hosted-root")({ sender: spaceView.webContents }), ROOT);
  const pairedId = (id) => ipc.get("desktop:local-computer-id")({ sender: spaceView.webContents }, id);
  assert.equal(await pairedId("0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b"), "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b", "the CLI pairing alone identifies this Space's Computer");
  const desktopComputerDir = path.join(home, "computer");
  fs.mkdirSync(desktopComputerDir, { recursive: true });
  fs.writeFileSync(
    path.join(desktopComputerDir, "computer.json"),
    JSON.stringify({
      space_url: SPACE,
      computer: "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a61",
      token: "desktop token",
      workspace: path.join(home, "workspace-desktop"),
    }),
  );
  assert.equal(
    await pairedId("0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b"),
    "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b",
    "a second desktop pairing still recognizes the CLI Computer",
  );
  assert.equal(
    await pairedId("0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a61"),
    "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a61",
  );
  assert.equal(await pairedId("remote"), null);

  now += 1_000;
  const opened = await ipc.get("desktop:open-your-spaces")({ sender: spaceView.webContents });
  assert.equal(opened.ok, true);
  const back = menuItem(menu, "Back to acme.example.com");
  assert.ok(back, "the native menu offers a way back to the source Space");
  back.click();
  await flush();
  assert.equal(windowTitle, "acme.example.com — Neha");
  assert.equal(fetches.length, 2, "the ordinary root return syncs the catalog too");

  const addSpace = menuItem(menu, "Add a Space…");
  addSpace.click();
  await flush();
  const launcherView = views.find((view) =>
    view.webContents.loads.includes("neha://ui/desktop.html"),
  );
  assert.ok(launcherView, "the launcher is a trusted catalog reader");
  const updateState = await ipc.get("updater:state")({
    sender: launcherView.webContents,
    senderFrame: launcherView.webContents.mainFrame,
  });
  assert.equal(updateState.supported, false);
  assert.equal(updateState.reason, "development");
  assert.equal(
    await ipc.get("updater:state")({
      sender: launcherView.webContents,
      senderFrame: { url: "https://untrusted.example/", processId: 1, routingId: 1 },
    }),
    null,
    "a trusted view still cannot use updater IPC from a non-neha frame",
  );
  const updateMenu = menu.find((item) => item.label === "Neha");
  assert.ok(updateMenu.submenu.some((item) => item.label === "Neha v0.0.0" && item.enabled === false));

  now += 1_000;
  await ipc.get("desktop:spaces-list")({ sender: launcherView.webContents });
  await flush();
  assert.equal(fetches.length, 2, "ordinary catalog refreshes keep the fifteen-second throttle");

  now += 15_000;
  await ipc.get("desktop:spaces-list")({ sender: launcherView.webContents });
  await flush();
  assert.equal(fetches.length, 3, "an ordinary refresh runs after the throttle window");

  await ipc.get("desktop:spaces-open")({ sender: launcherView.webContents }, SPACE);
  await flush();
  await ipc.get("desktop:open-your-spaces")({ sender: spaceView.webContents });
  rootView.webContents.emit("will-navigate", { preventDefault: () => {} }, FAILED_HANDOFF);
  await flush();

  assert.equal(spaceView.webContents.referrers.at(-1), `${ROOT}/`);
  const failure = logLines.find((line) =>
    line.includes("could not open the Space from Your Spaces"),
  );
  assert.ok(failure, "the failed handoff is reported");
  assert.match(failure, /https:\/\/acme\.example\.com/);
  assert.match(failure, /Error/);
  for (const secret of ["one-time", "%63ode", "note=hidden", "__auth", "?"]) {
    assert.equal(failure.includes(secret), false, failure);
  }
});
