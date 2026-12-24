const test = require("node:test");
const assert = require("node:assert/strict");
const path = require("node:path");

const createWindows = require("../src/windows");

function makeSession() {
  const storageCleared = [];
  let cacheClears = 0;
  let beforeRequest = null;
  return {
    storageCleared,
    get cacheClears() {
      return cacheClears;
    },
    get beforeRequest() {
      return beforeRequest;
    },
    setPermissionRequestHandler: () => {},
    setPermissionCheckHandler: () => {},
    clearStorageData: async (opts) => {
      storageCleared.push(opts);
    },
    clearCache: async () => {
      cacheClears += 1;
    },
    webRequest: {
      onBeforeRequest: (filter, listener) => {
        beforeRequest = { filter, listener };
      },
    },
  };
}

function makeView(url, targetSession) {
  let reloads = 0;
  let forceReloads = 0;
  return {
    get reloads() {
      return reloads;
    },
    get forceReloads() {
      return forceReloads;
    },
    webContents: {
      session: targetSession,
      isDestroyed: () => false,
      getURL: () => url,
      reload: () => {
        reloads += 1;
      },
      reloadIgnoringCache: () => {
        forceReloads += 1;
      },
    },
  };
}

function makeDeps({ defaultSession, spaces, activeKey, extraCtx = {}, BrowserWindowClass }) {
  const ctx = {
    UI_SCHEME: "neha:",
    spaces,
    activeKey,
    rootActive: false,
    errorTarget: null,
    model: { remotes: [] },
    log: () => {},
    liveView: (v) => v,
    ...extraCtx,
  };
  const electron = {
    app: { getLocale: () => "en-US" },
    BrowserWindow: BrowserWindowClass ?? class {},
    Menu: { buildFromTemplate: () => ({ popup: () => {} }) },
    Notification: class {},
    WebContentsView: class {},
    clipboard: { writeText: () => {} },
    nativeTheme: { shouldUseDarkColors: false, on: () => {} },
    session: { defaultSession },
    shell: { openExternal: async () => {} },
    systemPreferences: {},
  };
  const lib = {
    URL,
    hidesOnClose: () => false,
    logs: { redactUrl: (u) => u },
    parseSpaceTitle: () => null,
    path,
    process,
    selection: {
      LOCAL_KEY: "local",
      originKey: (u) => {
        try {
          return new URL(u).origin;
        } catch {
          return null;
        }
      },
    },
  };
  return { ctx, win: createWindows({ ctx, electron, lib }) };
}

test("desktop startup disables service workers without touching cookies and blocks only /sw.js", async () => {
  const defaultSession = makeSession();
  const spaces = new Map();
  class FakeWindow {
    constructor() {
      this.contentView = { addChildView: () => {}, removeChildView: () => {} };
    }
    on() {}
    once() {}
    getContentSize() {
      return [1200, 800];
    }
    setTitle() {}
    isDestroyed() {
      return false;
    }
  }
  const { win } = makeDeps({
    defaultSession,
    spaces,
    activeKey: null,
    BrowserWindowClass: FakeWindow,
    extraCtx: {
      installMenu: () => {},
      refreshSpaceLists: () => {},
      applyWindowTitle: () => {},
      layout: () => {},
      createCompanionWindows: () => {},
      quitting: false,
      captureMode: false,
      REPO_ROOT: path.resolve(__dirname, "../../.."),
      appIdentity: { productName: "Neha" },
    },
  });

  win.createWindow();

  assert.deepEqual(defaultSession.storageCleared, [
    { storages: ["serviceworkers", "cachestorage"] },
  ]);
  assert.ok(defaultSession.beforeRequest, "onBeforeRequest must be installed on defaultSession");

  const check = (url) => {
    let result;
    defaultSession.beforeRequest.listener({ url }, (answer) => {
      result = answer;
    });
    return result;
  };
  assert.deepEqual(check("https://qa.example.com/sw.js"), { cancel: true });
  assert.deepEqual(check("https://prod.example.com/sw.js?v=1"), { cancel: true });
  assert.deepEqual(check("https://qa.example.com/api/files/sw.js"), { cancel: false });
  assert.deepEqual(check("https://qa.example.com/assets/app-123.js"), { cancel: false });
});

test("reloadActiveView clears only the active Space origin cache and isolates multi-version Spaces", async () => {
  const defaultSession = makeSession();
  const directSession = makeSession();
  const qaView = makeView("https://qa.example.com/chats/1", defaultSession);
  const prodView = makeView("https://prod.example.com/chats/2", defaultSession);
  const directView = makeView("https://abc123.p2p.neha.invalid/", directSession);
  const spaces = new Map([
    [
      "https://qa.example.com",
      { key: "https://qa.example.com", url: "https://qa.example.com/", view: qaView },
    ],
    [
      "https://prod.example.com",
      { key: "https://prod.example.com", url: "https://prod.example.com/", view: prodView },
    ],
    [
      "direct:abc",
      { key: "direct:abc", url: "https://abc123.p2p.neha.invalid/", view: directView },
    ],
  ]);
  const { ctx, win } = makeDeps({
    defaultSession,
    spaces,
    activeKey: "https://qa.example.com",
  });

  // Plain reload reloads only the active view and touches no caches.
  assert.equal(await win.reloadActiveView(), true);
  assert.equal(qaView.reloads, 1);
  assert.equal(prodView.reloads, 0);
  assert.equal(defaultSession.storageCleared.length, 0);
  assert.equal(defaultSession.cacheClears, 0);

  // Clear Cache and Reload scopes storage clearing to QA's origin alone and leaves cookies untouched.
  assert.equal(await win.reloadActiveView({ clearCache: true }), true);
  assert.equal(qaView.forceReloads, 1);
  assert.equal(prodView.forceReloads, 0);
  assert.deepEqual(defaultSession.storageCleared, [
    { origin: "https://qa.example.com", storages: ["serviceworkers", "cachestorage"] },
  ]);
  assert.equal(defaultSession.cacheClears, 1);
  assert.equal(directSession.storageCleared.length, 0);

  // Switching to a Direct Space clears only that Direct Space's isolated partition.
  ctx.activeKey = "direct:abc";
  assert.equal(await win.reloadActiveView({ clearCache: true }), true);
  assert.equal(directView.forceReloads, 1);
  assert.deepEqual(directSession.storageCleared, [
    { origin: "https://abc123.p2p.neha.invalid", storages: ["serviceworkers", "cachestorage"] },
  ]);
  assert.equal(directSession.cacheClears, 1);
  assert.equal(defaultSession.cacheClears, 1);

  // Trusted non-HTTP(S) views (e.g. launcher) are ignored without clearing caches.
  const trustedView = makeView("neha://ui/desktop.html", defaultSession);
  spaces.set("trusted", { key: "trusted", url: "neha://ui/desktop.html", view: trustedView });
  ctx.activeKey = "trusted";
  assert.equal(await win.reloadActiveView({ clearCache: true }), false);
  assert.equal(trustedView.forceReloads, 0);
  assert.equal(defaultSession.cacheClears, 1);
});

test("createView disables service workers on Direct Space partitions and reloadActiveView handles error screens", async () => {
  const defaultSession = makeSession();
  const directSession = makeSession();
  const retriedSpaces = [];
  const retriedRoots = [];
  const spaces = new Map([
    [
      "https://qa.example.com",
      {
        key: "https://qa.example.com",
        url: "https://qa.example.com/",
        loadError: { failedUrl: "https://qa.example.com/chats" },
      },
    ],
    [
      "direct:abc",
      {
        key: "direct:abc",
        url: "https://abc123.p2p.neha.invalid/",
        direct: { peerOrigin: "https://abc123.p2p.neha.invalid" },
        loadError: { failedUrl: "https://abc123.p2p.neha.invalid/chats" },
      },
    ],
  ]);
  const { ctx, win } = makeDeps({
    defaultSession,
    spaces,
    activeKey: "https://qa.example.com",
    extraCtx: {
      directSessionFor: () => directSession,
      showSpace: async (key) => {
        retriedSpaces.push(key);
        return true;
      },
      openRoot: async (root, url) => {
        retriedRoots.push({ root, url });
        return true;
      },
    },
  });

  // createView with a Direct Space partition disables service workers on that partition.
  class FakeWebContentsView {
    constructor() {
      this.webContents = {
        on: () => {},
        setWindowOpenHandler: () => {},
        isDestroyed: () => false,
      };
    }
  }
  const directHarness = createWindows({
    ctx: {
      UI_SCHEME: "neha:",
      spaces,
      activeKey: "direct:abc",
      rootActive: false,
      errorTarget: null,
      model: { remotes: [] },
      log: () => {},
      liveView: (v) => v,
      directSessionFor: () => directSession,
    },
    electron: {
      app: { getLocale: () => "en-US" },
      BrowserWindow: class {},
      Menu: { buildFromTemplate: () => ({ popup: () => {} }) },
      Notification: class {},
      WebContentsView: FakeWebContentsView,
      clipboard: { writeText: () => {} },
      nativeTheme: { shouldUseDarkColors: false, on: () => {} },
      session: { defaultSession },
      shell: { openExternal: async () => {} },
      systemPreferences: {},
    },
    lib: {
      URL,
      hidesOnClose: () => false,
      logs: { redactUrl: (u) => u },
      parseSpaceTitle: () => null,
      path,
      process,
      selection: {
        LOCAL_KEY: "local",
        originKey: (u) => new URL(u).origin,
        savedRootFor: () => null,
      },
    },
  });
  directHarness.createView("https://abc123.p2p.neha.invalid/", spaces.get("direct:abc"), "space");
  assert.deepEqual(directSession.storageCleared, [
    { storages: ["serviceworkers", "cachestorage"] },
  ]);
  assert.ok(directSession.beforeRequest);

  // Error-screen reload with clearCache covers default Space, Direct Space, and Root targets.
  ctx.errorTarget = { kind: "space", key: "https://qa.example.com" };
  assert.equal(await win.reloadActiveView({ clearCache: true }), true);
  assert.deepEqual(defaultSession.storageCleared, [
    { origin: "https://qa.example.com", storages: ["serviceworkers", "cachestorage"] },
  ]);
  assert.deepEqual(retriedSpaces, ["https://qa.example.com"]);

  ctx.errorTarget = { kind: "space", key: "direct:abc" };
  assert.equal(await win.reloadActiveView({ clearCache: true }), true);
  assert.deepEqual(directSession.storageCleared.at(-1), {
    origin: "https://abc123.p2p.neha.invalid",
    storages: ["serviceworkers", "cachestorage"],
  });
  assert.deepEqual(retriedSpaces, ["https://qa.example.com", "direct:abc"]);

  ctx.errorTarget = { kind: "root" };
  ctx.rootOrigin = "https://console.example.com";
  ctx.rootLoadError = { failedUrl: "https://console.example.com/console" };
  assert.equal(await win.reloadActiveView({ clearCache: true }), true);
  assert.deepEqual(defaultSession.storageCleared.at(-1), {
    origin: "https://console.example.com",
    storages: ["serviceworkers", "cachestorage"],
  });
  assert.deepEqual(retriedRoots, [
    { root: "https://console.example.com", url: "https://console.example.com/console" },
  ]);
});
