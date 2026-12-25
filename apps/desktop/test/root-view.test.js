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
// A valid settings handoff whose load fails: the error log must stay redacted.
const FAILED_HANDOFF = `${SPACE}/__auth?code=one-time&to=settings`;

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

async function bootShell(
  t,
  {
    savedModel = null,
    onLoad = null,
    probeStatus = 200,
    onRequest = null,
    onFetch = null,
    exposeContext = false,
  } = {},
) {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "neha-root-view-"));
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  const modelFile = path.join(home, "desktop-space.json");
  if (savedModel !== null) {
    fs.writeFileSync(modelFile, JSON.stringify(savedModel));
  }
  const views = [];
  const ipc = new Map();
  const fetches = [];
  const requests = [];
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
    setPermissionCheckHandler: () => {},
    cookies: { get: async () => [], remove: async () => {} },
    fetch: async (url) => {
      fetches.push(url);
      if (onFetch) return onFetch(url);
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
      getLocale: () => "en-US",
      getPreferredSystemLanguages: () => ["en-US"],
      on: () => {},
      whenReady: () => ({
        // biome-ignore lint/suspicious/noThenProperty: test fake mirrors Electron's thenable whenReady.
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
        const view = fakeView(onLoad);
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
  const probeModule = {
    probe: async (origin) => ({
      status: typeof probeStatus === "function" ? await probeStatus(origin) : probeStatus,
    }),
    request: async (origin, options = {}) => {
      requests.push({ origin, path: options.path, method: options.method ?? "GET" });
      if (onRequest) return onRequest(origin, options);
      return { status: 404, body: "" };
    },
    send: async () => ({ status: 200 }),
  };
  class Clock extends Date {
    static now() {
      return now;
    }
  }
  const source = fs.readFileSync(path.join(__dirname, "../src/main.js"), "utf8");
  const context = vm.createContext({
    require: (name) => {
      if (name === "electron") return electron;
      if (name === "./selection") return selection;
      if (name === "./logs") return logs;
      if (name === "./probe") return probeModule;
      if (name.startsWith("./")) return require(`../src/${name.slice(2)}`);
      return require(name);
    },
    __dirname: path.join(__dirname, "../src"),
    process: {
      // The shell reads pairing tables through the CLI; CI has no Rust build.
      env: {
        NEHA_DESKTOP_FLAVOR: "stable",
        NEHA_DESKTOP_HOME: home,
        NEHA_COMPUTER_HOME: path.join(home, "cli"),
        NEHA_BIN: FAKE_CLI,
      },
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
    ...(exposeContext ? { __nehaTestBridge: {} } : {}),
  });
  vm.runInContext(source, context);
  await startup;
  return {
    home,
    modelFile,
    views,
    ipc,
    fetches,
    requests,
    logLines,
    children,
    defaultSession,
    menu: () => menu,
    windowTitle: () => windowTitle,
    advanceNow: (ms) => {
      now += ms;
    },
    readSaved: () => JSON.parse(fs.readFileSync(modelFile, "utf8")),
    readSavedIfAny: () =>
      fs.existsSync(modelFile) ? JSON.parse(fs.readFileSync(modelFile, "utf8")) : null,
    ctx: exposeContext ? context.__nehaTestBridge.published.ctx : null,
  };
}

test("a pre-PR5 Space lazily bootstraps, signs in via an independent root view, and hands off cleanly", async (t) => {
  const shell = await bootShell(t, {
    savedModel: {
      version: 3,
      remotes: [{ url: `${SPACE}/` }],
      last: SPACE,
    },
    onRequest: async (origin, options) => {
      if (origin === SPACE && options.path === "/api/space/bootstrap") {
        return {
          status: 200,
          body: JSON.stringify({ address_mode: "subdomain", root_origin: ROOT }),
        };
      }
      return { status: 404, body: "" };
    },
    onLoad: (contents, url, options) => {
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
    },
  });

  const bootstrapProbes = () => shell.requests.filter((req) => req.path === "/api/space/bootstrap");
  assert.equal(
    bootstrapProbes().length,
    1,
    "pre-PR5 remote probes /api/space/bootstrap once before loadURL",
  );
  assert.equal(bootstrapProbes()[0].origin, SPACE);

  const rootView = shell.views.find((view) =>
    view.options.webPreferences.additionalArguments.includes("--neha-root"),
  );
  const spaceView = shell.views.find((view) =>
    view.options.webPreferences.additionalArguments.includes("--neha-space"),
  );
  assert.ok(rootView, "the root sign-in gets its own view");
  assert.ok(spaceView, "the Space keeps its own view");
  assert.equal(rootView.options.webPreferences.session, shell.defaultSession);
  assert.equal(spaceView.options.webPreferences.session, shell.defaultSession);
  assert.equal(rootView.webContents.url, LOGIN);
  assert.equal(shell.windowTitle(), "Console — Neha");
  assert.equal(shell.children.includes(rootView), true);
  assert.equal(shell.children.includes(spaceView), false);
  assert.equal(
    shell.views.some((view) => view.webContents.loads.includes("neha://ui/desktop.html")),
    false,
    "an aborted same-document root load does not fall back to the launcher",
  );

  // Only a SingleOrigin Console shares its origin with a Space. On a Subdomain
  // deployment the bare root is the Console's own page and stays in the root
  // view, never becoming the Space's non-bridge page.
  let rootPrevented = false;
  rootView.webContents.emit(
    "will-navigate",
    { preventDefault: () => (rootPrevented = true) },
    `${ROOT}/`,
  );
  await flush();
  assert.equal(rootPrevented, false);
  assert.equal(shell.children.includes(rootView), true);
  assert.equal(shell.children.includes(spaceView), false);

  let saved = shell.readSaved();
  assert.equal(saved.last, SPACE, "the root never becomes the last Space");
  assert.deepEqual(saved.roots, [ROOT]);
  assert.equal(saved.remotes.length, 1);
  assert.equal(saved.remotes[0].addressMode, "subdomain");
  assert.equal(saved.remotes[0].rootOrigin, ROOT);
  assert.equal(await shell.ipc.get("desktop:hosted-root")({ sender: rootView.webContents }), null);
  assert.equal(
    await shell.ipc.get("desktop:local-computer-id")({ sender: rootView.webContents }),
    null,
  );
  for (const sender of [rootView.webContents, spaceView.webContents]) {
    assert.equal(await shell.ipc.get("updater:state")({ sender }), null);
    assert.equal((await shell.ipc.get("updater:check")({ sender })).ok, false);
    assert.equal(
      (await shell.ipc.get("updater:install")({ sender }, { confirmed: true })).ok,
      false,
    );
    assert.equal((await shell.ipc.get("updater:dismiss")({ sender })).ok, false);
    assert.equal((await shell.ipc.get("updater:release-notes")({ sender })).ok, false);
  }
  const computerDir = path.join(shell.home, "cli");
  fs.mkdirSync(computerDir, { recursive: true });
  fs.writeFileSync(
    path.join(computerDir, "computer.json"),
    JSON.stringify({
      version: 2,
      spaces: [
        {
          space_key: SPACE,
          space_url: SPACE,
          computer: "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b",
          token: "never expose this",
          workspace: path.join(shell.home, "workspace-cli"),
        },
      ],
    }),
  );
  const rootList = await shell.ipc.get("desktop:spaces-list")({ sender: rootView.webContents });
  assert.equal(rootList.spaces.length, 0);
  assert.equal(rootList.last, null);

  let prevented = false;
  rootView.webContents.emit("will-navigate", { preventDefault: () => (prevented = true) }, HANDOFF);
  assert.equal(prevented, true, "the root view must not load the handoff itself");
  await flush();

  assert.equal(spaceView.webContents.url, HANDOFF);
  assert.equal(spaceView.webContents.referrers.at(-1), `${ROOT}/`);
  assert.equal(shell.windowTitle(), "acme.example.com — Neha");
  assert.equal(shell.children.includes(spaceView), true);
  assert.equal(shell.children.includes(rootView), false);
  saved = shell.readSaved();
  assert.equal(saved.remotes[0].url, `${SPACE}/`);
  assert.equal(saved.remotes[0].addressMode, "subdomain");
  assert.equal(saved.remotes[0].rootOrigin, ROOT);
  assert.equal(JSON.stringify(saved).includes("one-time"), false);
  assert.equal(shell.fetches.length, 1, "returning from the root syncs the catalog");
  assert.equal(await shell.ipc.get("desktop:hosted-root")({ sender: spaceView.webContents }), ROOT);
  const pairedId = (id) =>
    shell.ipc.get("desktop:local-computer-id")({ sender: spaceView.webContents }, id);
  assert.equal(
    await pairedId("0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b"),
    "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b",
    "the CLI pairing alone identifies this Space's Computer",
  );
  const desktopComputerDir = path.join(shell.home, "computer");
  fs.mkdirSync(desktopComputerDir, { recursive: true });
  fs.writeFileSync(
    path.join(desktopComputerDir, "computer.json"),
    JSON.stringify({
      version: 2,
      spaces: [
        {
          space_key: SPACE,
          space_url: SPACE,
          computer: "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a61",
          token: "desktop token",
          workspace: path.join(shell.home, "workspace-desktop"),
        },
      ],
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

  shell.advanceNow(1_000);
  const opened = await shell.ipc.get("desktop:open-your-spaces")({ sender: spaceView.webContents });
  assert.equal(opened.ok, true);
  const back = menuItem(shell.menu(), "Back to acme.example.com");
  assert.ok(back, "the native menu offers a way back to the source Space");
  back.click();
  await flush();
  assert.equal(shell.windowTitle(), "acme.example.com — Neha");
  assert.equal(shell.fetches.length, 2, "the ordinary root return syncs the catalog too");

  const addSpace = menuItem(shell.menu(), "Add a Space…");
  addSpace.click();
  await flush();
  const launcherView = shell.views.find((view) =>
    view.webContents.loads.includes("neha://ui/desktop.html"),
  );
  assert.ok(launcherView, "the launcher is a trusted catalog reader");
  const updateState = await shell.ipc.get("updater:state")({
    sender: launcherView.webContents,
    senderFrame: launcherView.webContents.mainFrame,
  });
  assert.equal(updateState.supported, false);
  assert.equal(updateState.reason, "development");
  assert.equal(
    await shell.ipc.get("updater:state")({
      sender: launcherView.webContents,
      senderFrame: { url: "https://untrusted.example/", processId: 1, routingId: 1 },
    }),
    null,
    "a trusted view still cannot use updater IPC from a non-neha frame",
  );
  const updateMenu = shell.menu().find((item) => item.label === "Neha");
  assert.ok(
    updateMenu.submenu.some((item) => item.label === "Neha v0.0.0" && item.enabled === false),
  );

  shell.advanceNow(1_000);
  await shell.ipc.get("desktop:spaces-list")({ sender: launcherView.webContents });
  await flush();
  assert.equal(
    shell.fetches.length,
    2,
    "ordinary catalog refreshes keep the fifteen-second throttle",
  );

  shell.advanceNow(15_000);
  await shell.ipc.get("desktop:spaces-list")({ sender: launcherView.webContents });
  await flush();
  assert.equal(shell.fetches.length, 3, "an ordinary refresh runs after the throttle window");

  await shell.ipc.get("desktop:spaces-open")({ sender: launcherView.webContents }, SPACE);
  await flush();
  assert.equal(bootstrapProbes().length, 1, "persisted bootstrap metadata is not re-probed");

  // A brand-new Space opened through a root handoff stamps subdomain metadata directly.
  await shell.ipc.get("desktop:open-your-spaces")({ sender: spaceView.webContents });
  rootView.webContents.emit(
    "will-navigate",
    { preventDefault: () => {} },
    "https://studio.example.com/__auth?code=new-space",
  );
  await flush();
  saved = shell.readSaved();
  const studio = saved.remotes.find((entry) => entry.url === "https://studio.example.com/");
  assert.deepEqual(studio, {
    url: "https://studio.example.com/",
    addressMode: "subdomain",
    rootOrigin: ROOT,
  });
  assert.equal(
    bootstrapProbes().length,
    1,
    "root handoff stamps metadata without probing bootstrap",
  );

  await shell.ipc.get("desktop:open-your-spaces")({ sender: spaceView.webContents });
  rootView.webContents.emit("will-navigate", { preventDefault: () => {} }, FAILED_HANDOFF);
  await flush();

  assert.equal(spaceView.webContents.referrers.at(-1), `${ROOT}/`);
  const failure = shell.logLines.find((line) =>
    line.includes("could not open the Space from Your Spaces"),
  );
  assert.ok(failure, "the failed handoff is reported");
  assert.match(failure, /https:\/\/acme\.example\.com/);
  assert.match(failure, /Error/);
  for (const secret of ["one-time", "to=settings", "__auth", "?"]) {
    assert.equal(failure.includes(secret), false, failure);
  }
});

test("a 3-label SingleOrigin Space exposes no deployment root and rejects root login redirects", async (t) => {
  const singleSpace = "https://neha.example.com";
  const shell = await bootShell(t, {
    onRequest: async (origin, options) => {
      if (origin === singleSpace && options.path === "/api/space/bootstrap") {
        return {
          status: 200,
          body: JSON.stringify({
            address_mode: "single_origin",
            root_origin: singleSpace,
          }),
        };
      }
      return { status: 404, body: "" };
    },
  });

  const launcherView = shell.views.find((view) =>
    view.webContents.loads.includes("neha://ui/desktop.html"),
  );
  assert.ok(launcherView);

  const result = await shell.ipc.get("desktop:connect-remote")(
    { sender: launcherView.webContents },
    singleSpace,
  );
  assert.deepEqual(result, { ok: true });

  const saved = shell.readSaved();
  assert.equal(selection.savedRootFor(saved, singleSpace), null);
  assert.deepEqual(saved.remotes, [{ url: `${singleSpace}/`, addressMode: "single_origin" }]);
  assert.equal(saved.roots, undefined);

  const spaceView = shell.views.find((view) =>
    view.options.webPreferences.additionalArguments.includes("--neha-space"),
  );
  assert.ok(spaceView);
  assert.equal(await shell.ipc.get("desktop:hosted-root")({ sender: spaceView.webContents }), null);
  assert.equal(
    await shell.ipc.get("desktop:spaces-root")({ sender: launcherView.webContents }),
    null,
  );
  assert.equal(
    (await shell.ipc.get("desktop:open-your-spaces")({ sender: spaceView.webContents })).ok,
    false,
  );
  assert.equal(menuItem(shell.menu(), "Your Spaces"), null);

  let prevented = false;
  spaceView.webContents.emit(
    "will-redirect",
    { preventDefault: () => (prevented = true) },
    `${ROOT}/login?space=space-123`,
  );
  await flush();
  assert.equal(prevented, true, "SingleOrigin Space must reject redirects to parent domain login");
  assert.equal(
    shell.views.some((view) =>
      view.options.webPreferences.additionalArguments.includes("--neha-root"),
    ),
    false,
    "no root view may open for a SingleOrigin Space",
  );
  assert.ok(
    shell.logLines.some((line) => line.includes("blocked a redirect to https://example.com")),
  );
});

test("a SingleOrigin Console opens bridge-less in a root view and links back to its Space", async (t) => {
  const singleSpace = "https://neha.example.com";
  const shell = await bootShell(t, {
    onRequest: async (origin, options) => {
      if (origin === singleSpace && options.path === "/api/space/bootstrap") {
        return {
          status: 200,
          body: JSON.stringify({
            address_mode: "single_origin",
            root_origin: singleSpace,
          }),
        };
      }
      return { status: 404, body: "" };
    },
  });

  const launcherView = shell.views.find((view) =>
    view.webContents.loads.includes("neha://ui/desktop.html"),
  );
  assert.ok(launcherView);
  assert.deepEqual(
    await shell.ipc.get("desktop:connect-remote")(
      { sender: launcherView.webContents },
      singleSpace,
    ),
    { ok: true },
  );

  const spaceView = shell.views.find((view) =>
    view.options.webPreferences.additionalArguments.includes("--neha-space"),
  );
  assert.ok(spaceView);
  assert.equal(spaceView.webContents.url, `${singleSpace}/`);
  assert.equal(
    shell.views.some((view) =>
      view.options.webPreferences.additionalArguments.includes("--neha-root"),
    ),
    false,
    "a SingleOrigin Space starts without a root view",
  );

  // The Space's own origin also serves the Console, so a Console click must
  // leave the bridged Space view instead of rendering console.html inside it.
  let prevented = false;
  spaceView.webContents.emit(
    "will-navigate",
    { preventDefault: () => (prevented = true) },
    `${singleSpace}/console/spaces`,
  );
  assert.equal(prevented, true, "the Space view must not load the Console");
  await flush();
  await flush();

  const rootView = shell.views.find((view) =>
    view.options.webPreferences.additionalArguments.includes("--neha-root"),
  );
  assert.ok(rootView, "the Console gets its own bridge-less root view");
  assert.equal(rootView.webContents.url, `${singleSpace}/console/spaces`);
  assert.equal(shell.children.includes(rootView), true);
  assert.equal(shell.children.includes(spaceView), false);
  assert.equal(
    spaceView.webContents.url,
    `${singleSpace}/`,
    "the Space keeps its page for the way back",
  );
  assert.equal(shell.windowTitle(), "Console — Neha");
  assert.ok(menuItem(shell.menu(), "Back to neha.example.com"));
  assert.equal(
    shell.readSaved().roots,
    undefined,
    "a shared Console origin is not remembered as a deployment root",
  );

  // A Console link back to the Space names a Space page: the Space view takes
  // it, so the bridge-less root view never renders Space UI.
  prevented = false;
  rootView.webContents.emit(
    "will-navigate",
    { preventDefault: () => (prevented = true) },
    `${singleSpace}/settings`,
  );
  assert.equal(prevented, true, "the root view must not render Space settings");
  await flush();
  await flush();
  assert.equal(spaceView.webContents.url, `${singleSpace}/settings`);
  assert.equal(shell.children.includes(spaceView), true);
  assert.equal(shell.children.includes(rootView), false);
  assert.equal(shell.windowTitle(), "neha.example.com — Neha");
  assert.equal(menuItem(shell.menu(), "Back to neha.example.com"), null);

  // The Console's own "back to the Space" link is `/`, and returns the same way.
  prevented = false;
  spaceView.webContents.emit(
    "will-redirect",
    { preventDefault: () => (prevented = true) },
    `${singleSpace}/console`,
  );
  assert.equal(prevented, true, "a redirect into the Console is intercepted too");
  await flush();
  await flush();
  assert.equal(shell.children.includes(rootView), true);
  assert.equal(shell.children.includes(spaceView), false);
  rootView.webContents.emit("will-navigate", { preventDefault: () => {} }, `${singleSpace}/`);
  await flush();
  await flush();
  assert.equal(spaceView.webContents.url, `${singleSpace}/`);
  assert.equal(shell.children.includes(spaceView), true);
  assert.equal(shell.children.includes(rootView), false);
});

test("a SingleOrigin Space redirected to its Console on the first load opens the root view", async (t) => {
  const singleSpace = "https://neha.example.com";
  const consoleUrl = `${singleSpace}/console/account`;
  const shell = await bootShell(t, {
    onRequest: async (origin, options) => {
      if (origin === singleSpace && options.path === "/api/space/bootstrap") {
        return {
          status: 200,
          body: JSON.stringify({ address_mode: "single_origin" }),
        };
      }
      return { status: 404, body: "" };
    },
    onLoad: (contents, url) => {
      if (url !== `${singleSpace}/`) return;
      let prevented = false;
      contents.emit("will-redirect", { preventDefault: () => (prevented = true) }, consoleUrl);
      assert.equal(prevented, true, "the first load must not follow the Console redirect");
      throw new Error("the redirect was prevented");
    },
  });

  const launcherView = shell.views.find((view) =>
    view.webContents.loads.includes("neha://ui/desktop.html"),
  );
  assert.deepEqual(
    await shell.ipc.get("desktop:connect-remote")(
      { sender: launcherView.webContents },
      singleSpace,
    ),
    { ok: true },
  );
  await flush();

  const rootView = shell.views.find((view) =>
    view.options.webPreferences.additionalArguments.includes("--neha-root"),
  );
  const spaceView = shell.views.find((view) =>
    view.options.webPreferences.additionalArguments.includes("--neha-space"),
  );
  assert.ok(rootView, "the Console redirect opens the bridge-less root view");
  assert.equal(rootView.webContents.url, consoleUrl);
  assert.equal(shell.children.includes(rootView), true);
  assert.equal(shell.children.includes(spaceView), false);
  assert.equal(shell.windowTitle(), "Console — Neha");
  assert.ok(menuItem(shell.menu(), "Back to neha.example.com"));
  assert.equal(shell.readSaved().roots, undefined);
});

test("adding a valid Subdomain Space persists its root before loadURL so immediate 302 login and handoff work", async (t) => {
  const teamSpace = "https://team.example.com";
  const teamLogin = `${ROOT}/login?space=space-team`;
  const teamHandoff = `${teamSpace}/__auth?code=team-code`;
  let modelBeforeLoad = null;
  let shell;

  shell = await bootShell(t, {
    probeStatus: 302,
    onRequest: async (origin, options) => {
      if (origin === teamSpace && options.path === "/api/space/bootstrap") {
        return {
          status: 200,
          body: JSON.stringify({
            address_mode: "subdomain",
            root_origin: ROOT,
          }),
        };
      }
      return { status: 404, body: "" };
    },
    onLoad: (contents, url) => {
      if (url === `${teamSpace}/`) {
        modelBeforeLoad = shell.readSaved();
        let prevented = false;
        contents.emit("will-redirect", { preventDefault: () => (prevented = true) }, teamLogin);
        assert.equal(prevented, true);
        throw new Error("the redirect was prevented");
      }
    },
  });

  const launcherView = shell.views.find((view) =>
    view.webContents.loads.includes("neha://ui/desktop.html"),
  );
  const result = await shell.ipc.get("desktop:connect-remote")(
    { sender: launcherView.webContents },
    teamSpace,
  );
  assert.deepEqual(result, { ok: true });
  assert.deepEqual(modelBeforeLoad.remotes, [
    { url: `${teamSpace}/`, addressMode: "subdomain", rootOrigin: ROOT },
  ]);

  const rootView = shell.views.find((view) =>
    view.options.webPreferences.additionalArguments.includes("--neha-root"),
  );
  const spaceView = shell.views.find((view) =>
    view.options.webPreferences.additionalArguments.includes("--neha-space"),
  );
  assert.ok(rootView);
  assert.equal(rootView.webContents.url, teamLogin);

  rootView.webContents.emit("will-navigate", { preventDefault: () => {} }, teamHandoff);
  await flush();
  assert.equal(spaceView.webContents.url, teamHandoff);
  assert.equal(spaceView.webContents.referrers.at(-1), `${ROOT}/`);
  assert.equal(await shell.ipc.get("desktop:hosted-root")({ sender: spaceView.webContents }), ROOT);
  assert.ok(menuItem(shell.menu(), "Your Spaces"));
});

test("spoofed root_origin and N-1 404 bootstrap fail closed without double-probing", async (t) => {
  const evilSpace = "https://evil.com";
  const legacySpace = "https://legacy.example.com";
  const shell = await bootShell(t, {
    onRequest: async (origin, options) => {
      if (origin === evilSpace && options.path === "/api/space/bootstrap") {
        return {
          status: 200,
          body: JSON.stringify({
            address_mode: "subdomain",
            root_origin: "https://victim.com",
          }),
        };
      }
      return { status: 404, body: "" };
    },
  });

  const launcherView = shell.views.find((view) =>
    view.webContents.loads.includes("neha://ui/desktop.html"),
  );

  // Spoofed foreign root_origin is rejected fail-closed.
  assert.deepEqual(
    await shell.ipc.get("desktop:connect-remote")({ sender: launcherView.webContents }, evilSpace),
    { ok: true },
  );
  let saved = shell.readSaved();
  assert.equal(selection.savedRootFor(saved, evilSpace), null);
  assert.deepEqual(saved.remotes, [{ url: `${evilSpace}/` }]);
  const evilView = shell.views.at(-1);
  assert.equal(await shell.ipc.get("desktop:hosted-root")({ sender: evilView.webContents }), null);
  assert.equal(menuItem(shell.menu(), "Your Spaces"), null);
  let prevented = false;
  evilView.webContents.emit(
    "will-redirect",
    { preventDefault: () => (prevented = true) },
    "https://victim.com/login?space=evil",
  );
  await flush();
  assert.equal(prevented, true);
  assert.equal(
    shell.views.some((view) =>
      view.options.webPreferences.additionalArguments.includes("--neha-root"),
    ),
    false,
  );
  assert.equal(
    shell.requests.filter((req) => req.origin === evilSpace && req.path === "/api/space/bootstrap")
      .length,
    1,
  );

  // N-1 Space returning 404 falls back cleanly without probing twice or guessing a parent root.
  assert.deepEqual(
    await shell.ipc.get("desktop:connect-remote")(
      { sender: launcherView.webContents },
      legacySpace,
    ),
    { ok: true },
  );
  saved = shell.readSaved();
  assert.equal(selection.savedRootFor(saved, legacySpace), null);
  const legacyView = shell.views.at(-1);
  assert.equal(
    await shell.ipc.get("desktop:hosted-root")({ sender: legacyView.webContents }),
    null,
  );
  prevented = false;
  legacyView.webContents.emit(
    "will-redirect",
    { preventDefault: () => (prevented = true) },
    `${ROOT}/login?space=legacy`,
  );
  await flush();
  assert.equal(prevented, true);
  assert.equal(
    shell.requests.filter(
      (req) => req.origin === legacySpace && req.path === "/api/space/bootstrap",
    ).length,
    1,
  );
});

test("adding a SingleOrigin Console address saves the Space and opens it bridge-less", async (t) => {
  const singleSpace = "https://neha.example.com";
  const consoleUrl = `${singleSpace}/console/account`;
  const shell = await bootShell(t, {
    onRequest: async (origin, options) => {
      if (origin !== singleSpace) return { status: 404, body: "" };
      if (options.path === "/api/host/config") {
        return {
          status: 200,
          body: JSON.stringify({ address_mode: "single_origin", deployment_mode: "standalone" }),
        };
      }
      if (options.path === "/api/space/bootstrap") {
        return {
          status: 200,
          body: JSON.stringify({ address_mode: "single_origin", root_origin: singleSpace }),
        };
      }
      return { status: 404, body: "" };
    },
  });
  const launcherView = shell.views.find((view) =>
    view.webContents.loads.includes("neha://ui/desktop.html"),
  );
  assert.ok(launcherView);

  assert.deepEqual(
    await shell.ipc.get("desktop:spaces-add")({ sender: launcherView.webContents }, consoleUrl),
    { ok: true },
  );
  await flush();
  await flush();

  const rootView = shell.views.find((view) =>
    view.options.webPreferences.additionalArguments.includes("--neha-root"),
  );
  const bridgedConsole = shell.views.find(
    (view) =>
      view.webContents.loads.includes(consoleUrl) &&
      view.options.webPreferences.additionalArguments.includes("--neha-space"),
  );
  assert.ok(rootView, "the Console address opens the bridge-less root view");
  assert.equal(rootView.webContents.url, consoleUrl);
  assert.equal(bridgedConsole, undefined, "no Space renderer may load the Console");
  assert.deepEqual(
    shell.readSaved().remotes,
    [{ url: `${singleSpace}/`, addressMode: "single_origin" }],
    "the saved Space is the origin, not the Console page",
  );
  assert.equal(
    shell.readSaved().roots,
    undefined,
    "a SingleOrigin Console origin is not remembered as a deployment root",
  );

  // The Console's way back names the Space origin: the shared view takes it.
  rootView.webContents.emit("will-navigate", { preventDefault: () => {} }, `${singleSpace}/`);
  await flush();
  await flush();
  const spaceView = shell.views.find((view) =>
    view.options.webPreferences.additionalArguments.includes("--neha-space"),
  );
  assert.ok(spaceView, "the shared view returns for the Space");
  assert.equal(spaceView.webContents.url, `${singleSpace}/`);
  assert.equal(shell.children.includes(rootView), false);
  assert.equal(shell.readSaved().roots, undefined);
  assert.equal(
    shell.readSaved().remotes.some((entry) => entry.url.includes("default.")),
    false,
  );
});

test("adding a Subdomain deployment's bare root by address opens bridge-less and saves no Space", async (t) => {
  const root = "https://neha.example.com";
  const shell = await bootShell(t, {
    onRequest: async (origin, options) => {
      if (origin === root && options.path === "/api/host/config") {
        return {
          status: 200,
          body: JSON.stringify({
            address_mode: "subdomain",
            deployment_mode: "standalone",
            root_origin: root,
          }),
        };
      }
      return { status: 404, body: "" };
    },
    // The launcher's connect flow finds no session at the root, so the bare
    // address takes the in-app path to addRemoteSpace.
    onFetch: async (url) =>
      url === `${root}/api/host/config`
        ? new Response("Not found", { status: 404 })
        : new Response(JSON.stringify({ spaces: [] }), {
            status: 200,
            headers: { "content-type": "application/json" },
          }),
  });
  const launcherView = shell.views.find((view) =>
    view.webContents.loads.includes("neha://ui/desktop.html"),
  );
  assert.ok(launcherView);
  assert.deepEqual(
    await shell.ipc.get("desktop:connect-remote")({ sender: launcherView.webContents }, root),
    { ok: true },
  );
  await flush();
  await flush();

  const rootView = shell.views.find((view) =>
    view.options.webPreferences.additionalArguments.includes("--neha-root"),
  );
  assert.ok(rootView, "the bare root opens in the bridge-less root view");
  assert.equal(rootView.webContents.url, `${root}/`);
  assert.equal(
    shell.views.some(
      (view) =>
        view.options.webPreferences.additionalArguments.includes("--neha-space") &&
        view.webContents.loads.some((url) => url.startsWith(root)),
    ),
    false,
    "no Space renderer ever loads the Console root",
  );
  const saved = shell.readSaved();
  assert.deepEqual(saved.remotes, [], "the Console root is never saved as a Space");
  assert.deepEqual(saved.roots, [root], "the root the app reached is remembered");
});

test("a bare root whose config read fails is refused, never saved as a Space", async (t) => {
  const root = "https://neha.example.com";
  // The deployment root answers its page, but /api/host/config cannot be
  // read (a timeout or a dropped connection). The address must be refused
  // rather than guessed into a bridged Space, because whether it is a
  // Subdomain Console root is exactly what could not be learned.
  const shell = await bootShell(t, {
    onRequest: async (origin, options) => {
      if (origin === root && options.path === "/api/host/config") {
        throw new Error("the Space did not answer");
      }
      if (origin === root && options.path === "/api/space/bootstrap") {
        return { status: 404, body: "" };
      }
      return { status: 404, body: "" };
    },
    onFetch: async (url) =>
      url === `${root}/api/host/config`
        ? new Response("Not found", { status: 404 })
        : new Response(JSON.stringify({ spaces: [] }), {
            status: 200,
            headers: { "content-type": "application/json" },
          }),
  });
  const launcherView = shell.views.find((view) =>
    view.webContents.loads.includes("neha://ui/desktop.html"),
  );
  assert.ok(launcherView);
  const result = await shell.ipc.get("desktop:connect-remote")(
    { sender: launcherView.webContents },
    root,
  );
  assert.equal(result.ok, false, "the address is refused, not added");
  await flush();
  await flush();
  // No model was written at all: a refused address leaves the saved list as
  // it was, not with an empty remotes array that replaced it.
  assert.equal(
    shell.readSavedIfAny(),
    null,
    "nothing was saved as a Space, and no root was remembered either",
  );
  assert.equal(
    shell.views.some((view) =>
      view.options.webPreferences.additionalArguments.includes("--neha-space"),
    ),
    false,
    "no bridged Space renderer opened for the refused address",
  );
});

test("a saved SingleOrigin Console address reads back as the Space origin, never bridged Console", async (t) => {
  const singleSpace = "https://neha.example.com";
  const consoleUrl = `${singleSpace}/console/spaces`;
  const shell = await bootShell(t, {
    savedModel: {
      version: 3,
      remotes: [{ url: consoleUrl, addressMode: "single_origin" }],
      last: singleSpace,
    },
    onRequest: async (origin, options) => {
      if (origin !== singleSpace) return { status: 404, body: "" };
      if (options.path === "/api/space/bootstrap") {
        return {
          status: 200,
          body: JSON.stringify({ address_mode: "single_origin", root_origin: singleSpace }),
        };
      }
      return { status: 404, body: "" };
    },
  });
  await flush();
  await flush();

  const spaceView = shell.views.find((view) =>
    view.options.webPreferences.additionalArguments.includes("--neha-space"),
  );
  const rootView = shell.views.find((view) =>
    view.options.webPreferences.additionalArguments.includes("--neha-root"),
  );
  assert.equal(
    shell.readSaved().remotes[0].url,
    `${singleSpace}/`,
    "an earlier saved Console address is normalized to the Space origin",
  );
  assert.equal(rootView, undefined, "the Console page does not open for a saved Space");
  assert.ok(spaceView, "the Space view opens the origin");
  assert.equal(spaceView.webContents.url, `${singleSpace}/`);
  assert.equal(
    spaceView.webContents.loads.includes(consoleUrl),
    false,
    "the bridged Space view never loads the Console page",
  );

  // Moving into the Console and back lands on the Space origin in the
  // bridged view, not on a Console page.
  let prevented = false;
  spaceView.webContents.emit(
    "will-navigate",
    { preventDefault: () => (prevented = true) },
    consoleUrl,
  );
  assert.equal(prevented, true);
  await flush();
  await flush();
  const openedRoot = shell.views.find((view) =>
    view.options.webPreferences.additionalArguments.includes("--neha-root"),
  );
  assert.ok(openedRoot, "the Console gets its root view");
  assert.equal(openedRoot.webContents.url, consoleUrl);
  openedRoot.webContents.emit("will-navigate", { preventDefault: () => {} }, `${singleSpace}/`);
  await flush();
  await flush();
  assert.equal(spaceView.webContents.url, `${singleSpace}/`);
  assert.equal(
    spaceView.webContents.loads.includes(consoleUrl),
    false,
    "the way back never loads the Console in the bridged view",
  );
});

test("a saved Console address without metadata probes its Space and still opens bridge-less", async (t) => {
  const singleSpace = "https://neha.example.com";
  const consoleUrl = `${singleSpace}/console/admin`;
  const shell = await bootShell(t, {
    savedModel: {
      version: 3,
      remotes: [{ url: consoleUrl }],
      last: singleSpace,
    },
    onRequest: async (origin, options) => {
      if (origin !== singleSpace) return { status: 404, body: "" };
      if (options.path === "/api/space/bootstrap") {
        return {
          status: 200,
          body: JSON.stringify({ address_mode: "single_origin", root_origin: singleSpace }),
        };
      }
      return { status: 404, body: "" };
    },
  });
  await flush();
  await flush();
  await flush();

  const rootView = shell.views.find((view) =>
    view.options.webPreferences.additionalArguments.includes("--neha-root"),
  );
  const bridged = shell.views.filter(
    (view) =>
      view.options.webPreferences.additionalArguments.includes("--neha-space") &&
      view.webContents.loads.includes(consoleUrl),
  );
  assert.ok(rootView, "the probed Console address opens the root view");
  assert.equal(rootView.webContents.url, consoleUrl);
  assert.deepEqual(bridged, [], "no Space renderer loads the Console page");
  assert.equal(shell.readSaved().roots, undefined);
});

test("an unverifiable Console address falls back to the Space root, never bridged", async (t) => {
  const singleSpace = "https://neha.example.com";
  const consoleUrl = `${singleSpace}/account`;
  const shell = await bootShell(t, {
    savedModel: {
      version: 3,
      remotes: [{ url: consoleUrl }],
      last: singleSpace,
    },
    // The N-1 Space answers no bootstrap: its topology cannot be proven.
    onRequest: async () => ({ status: 404, body: "" }),
  });
  await flush();
  await flush();
  await flush();

  const spaceView = shell.views.find((view) =>
    view.options.webPreferences.additionalArguments.includes("--neha-space"),
  );
  const rootView = shell.views.find((view) =>
    view.options.webPreferences.additionalArguments.includes("--neha-root"),
  );
  assert.ok(spaceView, "the Space still opens");
  assert.equal(spaceView.webContents.url, `${singleSpace}/`);
  assert.equal(
    spaceView.webContents.loads.some((url) => url.endsWith("/account")),
    false,
    "an unverified Console address never loads in the bridged view",
  );
  assert.equal(rootView, undefined, "without a proven topology no root view is invented");
});

test("a Subdomain Space opens root Console and auth entries bridge-less and returns to the Space", async (t) => {
  const shell = await bootShell(t, {
    savedModel: {
      version: 3,
      remotes: [{ url: `${SPACE}/`, addressMode: "subdomain", rootOrigin: ROOT }],
      last: SPACE,
    },
  });
  const spaceView = shell.views.find((view) =>
    view.options.webPreferences.additionalArguments.includes("--neha-space"),
  );
  assert.ok(spaceView);
  assert.equal(spaceView.webContents.url, `${SPACE}/`);

  for (const target of [
    `${ROOT}/console/account`,
    `${ROOT}/console/spaces`,
    `${ROOT}/console/invitations`,
    `${ROOT}/console/admin`,
    `${ROOT}/device`,
    `${ROOT}/invite`,
    `${ROOT}/space-invite#secret`,
    LOGIN,
  ]) {
    let prevented = false;
    spaceView.webContents.emit(
      "will-navigate",
      { preventDefault: () => (prevented = true) },
      target,
    );
    assert.equal(prevented, true, target);
    await flush();
    await flush();

    const rootView = shell.views.find((view) =>
      view.options.webPreferences.additionalArguments.includes("--neha-root"),
    );
    assert.ok(rootView, target);
    assert.equal(rootView.webContents.url, target);
    assert.equal(shell.children.includes(rootView), true, target);
    assert.equal(shell.children.includes(spaceView), false, target);
    assert.equal(
      shell.views.some(
        (view) =>
          view.options.webPreferences.additionalArguments.includes("--neha-space") &&
          view.webContents.loads.includes(target),
      ),
      false,
      `no bridged Space view loads ${target}`,
    );

    const back = menuItem(shell.menu(), "Back to acme.example.com");
    assert.ok(back, target);
    back.click();
    await flush();
    await flush();
    assert.equal(shell.children.includes(spaceView), true, target);
    assert.equal(shell.children.includes(rootView), false, target);
    assert.equal(spaceView.webContents.url, `${SPACE}/`, target);
    assert.equal(shell.windowTitle(), "acme.example.com — Neha", target);
  }

  // An ordinary root path that is not a Console or auth entry stays blocked.
  let prevented = false;
  spaceView.webContents.emit(
    "will-navigate",
    { preventDefault: () => (prevented = true) },
    `${ROOT}/other`,
  );
  await flush();
  assert.equal(prevented, true);
  assert.ok(
    shell.logLines.some((line) => line.includes("blocked a navigation to https://example.com")),
  );
});

test("a hidden Space view cannot steal focus by navigating to the root Console", async (t) => {
  const secondSpace = "https://studio.example.com";
  const shell = await bootShell(t, {
    savedModel: {
      version: 3,
      remotes: [
        { url: `${SPACE}/`, addressMode: "subdomain", rootOrigin: ROOT },
        { url: `${secondSpace}/`, addressMode: "subdomain", rootOrigin: ROOT },
      ],
      last: SPACE,
    },
  });
  const firstView = shell.views.find((view) =>
    view.options.webPreferences.additionalArguments.includes("--neha-space"),
  );
  assert.ok(firstView);
  menuItem(shell.menu(), "Add a Space…").click();
  await flush();
  const launcherView = shell.views.find((view) =>
    view.webContents.loads.includes("neha://ui/desktop.html"),
  );
  assert.ok(launcherView);
  await shell.ipc.get("desktop:spaces-open")({ sender: launcherView.webContents }, secondSpace);
  await flush();
  const secondView = shell.views.find(
    (view) =>
      view !== firstView &&
      view.options.webPreferences.additionalArguments.includes("--neha-space") &&
      view.webContents.url === `${secondSpace}/`,
  );
  assert.ok(secondView);
  await shell.ipc.get("desktop:spaces-open")({ sender: launcherView.webContents }, SPACE);
  await flush();
  assert.equal(shell.children.includes(firstView), true);
  assert.equal(shell.children.includes(secondView), false);

  let prevented = false;
  secondView.webContents.emit(
    "will-navigate",
    { preventDefault: () => (prevented = true) },
    `${ROOT}/console/account`,
  );
  assert.equal(prevented, true, "the hidden view still never loads the root Console");
  await flush();
  await flush();
  assert.equal(
    shell.views.some((view) =>
      view.options.webPreferences.additionalArguments.includes("--neha-root"),
    ),
    false,
    "a background navigation does not open a root view over the active Space",
  );
  assert.equal(shell.children.includes(firstView), true);
  assert.equal(shell.children.includes(secondView), false);
  assert.ok(
    shell.logLines.some((line) => line.includes("blocked a navigation to https://example.com")),
  );
});

test("a hidden SingleOrigin Space view cannot steal focus for its Console", async (t) => {
  const firstSpace = "https://one.example.com";
  const secondSpace = "https://two.example.com";
  const shell = await bootShell(t, {
    savedModel: {
      version: 3,
      remotes: [
        { url: `${firstSpace}/`, addressMode: "single_origin" },
        { url: `${secondSpace}/`, addressMode: "single_origin" },
      ],
      last: firstSpace,
    },
  });
  const firstView = shell.views.find((view) =>
    view.options.webPreferences.additionalArguments.includes("--neha-space"),
  );
  assert.ok(firstView);
  menuItem(shell.menu(), "Add a Space…").click();
  await flush();
  const launcherView = shell.views.find((view) =>
    view.webContents.loads.includes("neha://ui/desktop.html"),
  );
  assert.ok(launcherView);
  await shell.ipc.get("desktop:spaces-open")({ sender: launcherView.webContents }, secondSpace);
  await flush();
  const secondView = shell.views.find(
    (view) =>
      view !== firstView &&
      view.options.webPreferences.additionalArguments.includes("--neha-space") &&
      view.webContents.url === `${secondSpace}/`,
  );
  assert.ok(secondView);
  await shell.ipc.get("desktop:spaces-open")({ sender: launcherView.webContents }, firstSpace);
  await flush();

  let prevented = false;
  secondView.webContents.emit(
    "will-navigate",
    { preventDefault: () => (prevented = true) },
    `${secondSpace}/console/account`,
  );
  assert.equal(prevented, true, "the hidden view still never loads its Console");
  await flush();
  await flush();
  assert.equal(
    shell.views.some((view) =>
      view.options.webPreferences.additionalArguments.includes("--neha-root"),
    ),
    false,
    "a background Console navigation does not open a root view over the active Space",
  );
  assert.equal(shell.children.includes(firstView), true);
  assert.equal(shell.children.includes(secondView), false);
  assert.ok(
    shell.logLines.some((line) => line.includes("blocked a navigation to https://two.example.com")),
  );
});

test("a SingleOrigin console origin never syncs a default-subdomain ghost Space", async (t) => {
  const singleSpace = "https://neha.example.com";
  const consoleUrl = `${singleSpace}/console/account`;
  const shell = await bootShell(t, {
    onRequest: async (origin, options) => {
      if (origin !== singleSpace) return { status: 404, body: "" };
      if (options.path === "/api/host/config") {
        return {
          status: 200,
          body: JSON.stringify({ address_mode: "single_origin", deployment_mode: "standalone" }),
        };
      }
      if (options.path === "/api/space/bootstrap") {
        return {
          status: 200,
          body: JSON.stringify({ address_mode: "single_origin", root_origin: singleSpace }),
        };
      }
      return { status: 404, body: "" };
    },
    onFetch: async (url) => {
      if (url === `${singleSpace}/api/host/spaces`) {
        return new Response(
          JSON.stringify({
            spaces: [
              { address: "default", name: "Owner", url: `${singleSpace}/`, status: "active" },
            ],
          }),
          { status: 200, headers: { "content-type": "application/json" } },
        );
      }
      return new Response(JSON.stringify({ spaces: [] }), {
        status: 200,
        headers: { "content-type": "application/json" },
      });
    },
  });
  const launcherView = shell.views.find((view) =>
    view.webContents.loads.includes("neha://ui/desktop.html"),
  );
  assert.ok(launcherView);
  assert.deepEqual(
    await shell.ipc.get("desktop:spaces-add")({ sender: launcherView.webContents }, consoleUrl),
    { ok: true },
  );
  await flush();
  await flush();

  const rootView = shell.views.find((view) =>
    view.options.webPreferences.additionalArguments.includes("--neha-root"),
  );
  assert.ok(rootView);
  assert.equal(rootView.webContents.url, consoleUrl);
  assert.equal(shell.readSaved().roots, undefined);

  // Returning to the Space from the Console triggers syncCatalog; the
  // SingleOrigin origin is not a catalog root and never becomes a Space.
  rootView.webContents.emit("will-navigate", { preventDefault: () => {} }, `${singleSpace}/`);
  await flush();
  await flush();
  await flush();
  const spaceView = shell.views.find((view) =>
    view.options.webPreferences.additionalArguments.includes("--neha-space"),
  );
  assert.ok(spaceView);
  assert.equal(shell.children.includes(spaceView), true);
  const saved = shell.readSaved();
  assert.equal(saved.roots, undefined);
  assert.deepEqual(saved.remotes, [{ url: `${singleSpace}/`, addressMode: "single_origin" }]);
  assert.equal(
    saved.remotes.some((entry) => entry.url.includes("default.")),
    false,
  );
});

test("a polluted SingleOrigin save heals on startup without a default-subdomain ghost", async (t) => {
  const singleSpace = "https://neha.example.com";
  const shell = await bootShell(t, {
    savedModel: {
      version: 3,
      roots: [singleSpace],
      remotes: [
        { url: `${singleSpace}/`, addressMode: "single_origin" },
        {
          url: "https://default.neha.example.com/",
          name: "Owner",
          catalog: true,
          addressMode: "subdomain",
          rootOrigin: singleSpace,
        },
      ],
      last: singleSpace,
    },
  });
  await flush();
  await flush();
  const saved = shell.readSaved();
  assert.equal(saved.roots, undefined);
  assert.deepEqual(saved.remotes, [{ url: `${singleSpace}/`, addressMode: "single_origin" }]);
  assert.equal(saved.last, singleSpace);
  assert.equal(
    shell.views.some((view) =>
      view.webContents.loads.some((url) => url.includes("default.neha.example.com")),
    ),
    false,
  );
});

test("a Space with no address mode probes before opening its Console bridge-less", async (t) => {
  const singleSpace = "https://neha.example.com";
  const consoleUrl = `${singleSpace}/console/account`;
  const shell = await bootShell(t, {
    savedModel: {
      version: 3,
      remotes: [{ url: `${singleSpace}/` }],
      last: singleSpace,
    },
    onRequest: async (origin, options) => {
      if (origin !== singleSpace) return { status: 404, body: "" };
      if (options.path === "/api/host/config") {
        return {
          status: 200,
          body: JSON.stringify({ address_mode: "single_origin", deployment_mode: "standalone" }),
        };
      }
      return { status: 404, body: "" };
    },
  });
  const spaceView = shell.views.find((view) =>
    view.options.webPreferences.additionalArguments.includes("--neha-space"),
  );
  assert.ok(spaceView);
  assert.equal(spaceView.webContents.url, `${singleSpace}/`);
  assert.equal(shell.readSaved().remotes[0].addressMode, undefined);

  let prevented = false;
  spaceView.webContents.emit(
    "will-navigate",
    { preventDefault: () => (prevented = true) },
    consoleUrl,
  );
  assert.equal(prevented, true, "the Console path never loads in the bridged Space view");
  await flush();
  await flush();
  await flush();

  const rootView = shell.views.find((view) =>
    view.options.webPreferences.additionalArguments.includes("--neha-root"),
  );
  assert.ok(rootView, "the confirmed Hosted single-origin opens the bridge-less root view");
  assert.equal(rootView.webContents.url, consoleUrl);
  assert.equal(
    shell.views.some(
      (view) =>
        view.options.webPreferences.additionalArguments.includes("--neha-space") &&
        view.webContents.loads.includes(consoleUrl),
    ),
    false,
    "no bridged Space renderer loads the Console",
  );
  assert.equal(shell.children.includes(rootView), true);
  assert.equal(shell.children.includes(spaceView), false);
  const saved = shell.readSaved();
  assert.equal(saved.remotes[0].addressMode, "single_origin");
  assert.equal(saved.roots, undefined);
});

test("an unproven remote Space never loads a Console path in its bridged view", async (t) => {
  const singleSpace = "https://neha.example.com";
  const consoleUrl = `${singleSpace}/console/account`;
  const shell = await bootShell(t, {
    savedModel: {
      version: 3,
      remotes: [{ url: `${singleSpace}/` }],
      last: singleSpace,
    },
    onRequest: async (origin, options) => {
      if (origin === singleSpace && options.path === "/api/host/config") {
        return {
          status: 200,
          body: JSON.stringify({ address_mode: "single_origin", deployment_mode: "local" }),
        };
      }
      return { status: 404, body: "" };
    },
  });
  const spaceView = shell.views.find((view) =>
    view.options.webPreferences.additionalArguments.includes("--neha-space"),
  );
  assert.ok(spaceView);
  let prevented = false;
  spaceView.webContents.emit(
    "will-navigate",
    { preventDefault: () => (prevented = true) },
    consoleUrl,
  );
  assert.equal(prevented, true);
  await flush();
  await flush();
  await flush();
  assert.equal(spaceView.webContents.url, `${singleSpace}/`);
  assert.equal(
    spaceView.webContents.loads.includes(consoleUrl),
    false,
    "an unproven topology is never loaded in the bridged view",
  );
  assert.equal(
    shell.views.some((view) =>
      view.options.webPreferences.additionalArguments.includes("--neha-root"),
    ),
    false,
    "a Local deployment is not probed into a Hosted root view",
  );
  assert.equal(shell.readSaved().remotes[0].addressMode, undefined);
  assert.ok(
    shell.logLines.some((line) =>
      line.includes("blocked a navigation to https://neha.example.com"),
    ),
  );
});

test("a Local deployment bootstrap never proves a Hosted SingleOrigin Console while config is unavailable", async (t) => {
  const singleSpace = "https://neha.example.com";
  const consoleUrl = `${singleSpace}/console/account`;
  const shell = await bootShell(t, {
    savedModel: {
      version: 3,
      remotes: [{ url: `${singleSpace}/` }],
      last: singleSpace,
    },
    onRequest: async (origin, options) => {
      if (origin !== singleSpace) return { status: 404, body: "" };
      if (options.path === "/api/space/bootstrap") {
        return {
          status: 200,
          body: JSON.stringify({
            address_mode: "single_origin",
            deployment_mode: "local",
            root_origin: singleSpace,
          }),
        };
      }
      // The deployment config is transiently unavailable, so the probe must
      // fall back to the Space bootstrap.
      return { status: 404, body: "" };
    },
  });
  const spaceView = shell.views.find((view) =>
    view.options.webPreferences.additionalArguments.includes("--neha-space"),
  );
  assert.ok(spaceView);
  assert.equal(spaceView.webContents.url, `${singleSpace}/`);
  assert.equal(
    shell.readSaved().remotes[0].addressMode,
    undefined,
    "a Local deployment's bootstrap is not saved as Hosted SingleOrigin",
  );
  assert.equal(shell.readSaved().roots, undefined);

  let prevented = false;
  spaceView.webContents.emit(
    "will-navigate",
    { preventDefault: () => (prevented = true) },
    consoleUrl,
  );
  assert.equal(prevented, true);
  await flush();
  await flush();
  await flush();
  await flush();
  assert.equal(spaceView.webContents.url, `${singleSpace}/`);
  assert.equal(
    spaceView.webContents.loads.includes(consoleUrl),
    false,
    "a Local deployment is never loaded as a bridged Console",
  );
  assert.equal(
    shell.views.some((view) =>
      view.options.webPreferences.additionalArguments.includes("--neha-root"),
    ),
    false,
    "a Local deployment is not probed into a Hosted root view",
  );
  assert.equal(shell.readSaved().remotes[0].addressMode, undefined);
  assert.ok(
    shell.requests.some((req) => req.origin === singleSpace && req.path === "/api/host/config"),
    "the probe asks the deployment config first",
  );
  assert.ok(
    shell.requests.filter(
      (req) => req.origin === singleSpace && req.path === "/api/space/bootstrap",
    ).length >= 2,
    "the probe falls back to the Space bootstrap",
  );
  assert.ok(
    shell.logLines.some((line) =>
      line.includes("blocked a navigation to https://neha.example.com"),
    ),
  );
});

test("a stale Local SingleOrigin save heals from its bootstrap and never opens a Hosted Console", async (t) => {
  const localOrigin = "https://neha.example.com";
  const consoleUrl = `${localOrigin}/console/account`;
  const shell = await bootShell(t, {
    savedModel: {
      version: 3,
      remotes: [{ url: `${localOrigin}/`, addressMode: "single_origin" }],
      last: localOrigin,
    },
    onRequest: async (origin, options) => {
      if (origin !== localOrigin) return { status: 404, body: "" };
      if (options.path === "/api/space/bootstrap") {
        return {
          status: 200,
          body: JSON.stringify({
            address_mode: "single_origin",
            deployment_mode: "local",
            root_origin: localOrigin,
          }),
        };
      }
      return { status: 404, body: "" };
    },
  });
  await flush();
  await flush();
  await flush();

  const spaceView = shell.views.find((view) =>
    view.options.webPreferences.additionalArguments.includes("--neha-space"),
  );
  assert.ok(spaceView);
  assert.equal(spaceView.webContents.url, `${localOrigin}/`);
  assert.equal(
    shell.views.some((view) =>
      view.options.webPreferences.additionalArguments.includes("--neha-root"),
    ),
    false,
    "a Local deployment opens in its Space view, not a Hosted root view",
  );
  const healed = shell.readSaved();
  assert.equal(healed.remotes[0].addressMode, undefined, "the stale SingleOrigin tag is gone");
  assert.equal(healed.remotes[0].rootOrigin, undefined);
  assert.equal(healed.roots, undefined);

  let prevented = false;
  spaceView.webContents.emit(
    "will-navigate",
    { preventDefault: () => (prevented = true) },
    consoleUrl,
  );
  assert.equal(prevented, true);
  await flush();
  await flush();
  await flush();
  await flush();
  assert.equal(spaceView.webContents.url, `${localOrigin}/`);
  assert.equal(
    spaceView.webContents.loads.includes(consoleUrl),
    false,
    "a healed Local deployment is never loaded as a bridged Console",
  );
  assert.equal(
    shell.views.some((view) =>
      view.options.webPreferences.additionalArguments.includes("--neha-root"),
    ),
    false,
    "the healed Local deployment does not open a Hosted root view",
  );
  assert.equal(shell.readSaved().remotes[0].addressMode, undefined);
  assert.ok(
    shell.logLines.some((line) =>
      line.includes("blocked a navigation to https://neha.example.com"),
    ),
  );
});

test("a Local Space Console-looking path stays in its bridged view", async (t) => {
  const localOrigin = "http://neha-local.localhost:7337";
  const shell = await bootShell(t, {
    exposeContext: true,
    savedModel: { version: 3, remotes: [], last: null },
  });
  shell.ctx.ensureLocalSpace = async () => `${localOrigin}/`;
  await shell.ctx.showSpace("local");
  await flush();
  const localView = shell.views.find((view) =>
    view.options.webPreferences.additionalArguments.includes("--neha-space"),
  );
  assert.ok(localView);
  assert.equal(localView.webContents.url, `${localOrigin}/`);
  let prevented = false;
  localView.webContents.emit(
    "will-navigate",
    { preventDefault: () => (prevented = true) },
    `${localOrigin}/console/account`,
  );
  await flush();
  await flush();
  assert.equal(prevented, false, "a Local Space is not intercepted as a remote Hosted Console");
  assert.equal(
    shell.views.some((view) =>
      view.options.webPreferences.additionalArguments.includes("--neha-root"),
    ),
    false,
  );
  assert.equal(shell.children.includes(localView), true);
});

test("a root handoff carrying the settings destination opens the Space with the parameter intact", async (t) => {
  const settingsHandoff = `${SPACE}/__auth?code=one-time&to=settings`;
  const shell = await bootShell(t, {
    savedModel: {
      version: 3,
      remotes: [{ url: `${SPACE}/`, addressMode: "subdomain", rootOrigin: ROOT }],
      last: SPACE,
    },
  });
  const spaceView = shell.views.find((view) =>
    view.options.webPreferences.additionalArguments.includes("--neha-space"),
  );
  assert.ok(spaceView);
  shell.advanceNow(1_000);
  const opened = await shell.ipc.get("desktop:open-your-spaces")({
    sender: spaceView.webContents,
  });
  assert.equal(opened.ok, true);
  const rootView = shell.views.find((view) =>
    view.options.webPreferences.additionalArguments.includes("--neha-root"),
  );
  assert.ok(rootView);

  let prevented = false;
  rootView.webContents.emit(
    "will-navigate",
    { preventDefault: () => (prevented = true) },
    settingsHandoff,
  );
  assert.equal(prevented, true, "the root view hands the settings URL to the Space");
  await flush();
  await flush();
  assert.equal(spaceView.webContents.url, settingsHandoff);
  assert.equal(spaceView.webContents.referrers.at(-1), `${ROOT}/`);
  assert.equal(shell.windowTitle(), "acme.example.com — Neha");
  assert.equal(shell.children.includes(spaceView), true);
  assert.equal(shell.children.includes(rootView), false);
  const saved = shell.readSaved();
  assert.equal(JSON.stringify(saved).includes("one-time"), false);
  assert.equal(saved.remotes[0].url, `${SPACE}/`);
});

test("returning from a SingleOrigin Console keeps a Space already at the target page", async (t) => {
  const singleSpace = "https://neha.example.com";
  const shell = await bootShell(t, {
    exposeContext: true,
    onRequest: async (origin, options) => {
      if (origin === singleSpace && options.path === "/api/space/bootstrap") {
        return {
          status: 200,
          body: JSON.stringify({ address_mode: "single_origin", root_origin: singleSpace }),
        };
      }
      return { status: 404, body: "" };
    },
  });
  const launcherView = shell.views.find((view) =>
    view.webContents.loads.includes("neha://ui/desktop.html"),
  );
  assert.ok(launcherView);
  assert.deepEqual(
    await shell.ipc.get("desktop:connect-remote")(
      { sender: launcherView.webContents },
      singleSpace,
    ),
    { ok: true },
  );
  const spaceView = shell.views.find((view) =>
    view.options.webPreferences.additionalArguments.includes("--neha-space"),
  );
  assert.ok(spaceView);
  assert.equal(spaceView.webContents.url, `${singleSpace}/`);
  const loadsBefore = spaceView.webContents.loads.length;

  let prevented = false;
  spaceView.webContents.emit(
    "will-navigate",
    { preventDefault: () => (prevented = true) },
    `${singleSpace}/console/account`,
  );
  assert.equal(prevented, true);
  await flush();
  await flush();
  const rootView = shell.views.find((view) =>
    view.options.webPreferences.additionalArguments.includes("--neha-root"),
  );
  assert.ok(rootView);
  assert.equal(rootView.webContents.url, `${singleSpace}/console/account`);

  // A credential-bearing return address is refused, not loaded or followed.
  let credPrevented = false;
  rootView.webContents.emit(
    "will-navigate",
    { preventDefault: () => (credPrevented = true) },
    "https://user:secret@neha.example.com/",
  );
  assert.equal(credPrevented, true);
  await shell.ctx.returnToRootSpaceAt("https://user:secret@neha.example.com/");
  await flush();
  assert.equal(spaceView.webContents.loads.length, loadsBefore);
  assert.equal(spaceView.webContents.url, `${singleSpace}/`);
  assert.ok(
    shell.logLines.some((line) =>
      line.includes("blocked a navigation to https://neha.example.com"),
    ),
  );

  // The Console's link back to the Space root already shown does not reload.
  rootView.webContents.emit("will-navigate", { preventDefault: () => {} }, `${singleSpace}/`);
  await flush();
  await flush();
  assert.equal(shell.children.includes(spaceView), true);
  assert.equal(shell.children.includes(rootView), false);
  assert.equal(spaceView.webContents.url, `${singleSpace}/`);
  assert.equal(
    spaceView.webContents.loads.length,
    loadsBefore,
    "returning to the page already shown preserves the draft and skips loadURL",
  );
});
