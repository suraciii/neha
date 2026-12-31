// Space history navigation: the guarded back/forward helper on the active
// Space view, its menu accelerators, and the window command and swipe events.
const assert = require("node:assert/strict");
const { EventEmitter } = require("node:events");
const path = require("node:path");
const { test } = require("node:test");

const { buildMenuTemplate } = require("../src/menu");
const selection = require("../src/selection");
const createWindows = require("../src/windows");
const { createTestShell } = require("./support/shell-harness");

function fakeElectron() {
  const windows = [];
  const views = [];
  class FakeWindow extends EventEmitter {
    constructor(options) {
      super();
      this.options = options;
      this.hidden = false;
      this.children = [];
      this.contentView = {
        addChildView: (view) => {
          const existing = this.children.indexOf(view);
          if (existing >= 0) this.children.splice(existing, 1);
          this.children.push(view);
        },
        removeChildView: (view) => {
          const index = this.children.indexOf(view);
          if (index >= 0) this.children.splice(index, 1);
        },
      };
      windows.push(this);
    }
    isDestroyed() {
      return false;
    }
    hide() {
      this.hidden = true;
    }
    show() {}
    focus() {}
    getContentSize() {
      return [1200, 800];
    }
    setBackgroundColor() {}
    setTitle() {}
  }
  class FakeView {
    constructor(options) {
      this.options = options;
      this.webContents = new EventEmitter();
      this.webContents.loadURL = async () => {};
      this.webContents.setWindowOpenHandler = () => {};
      this.webContents.isDestroyed = () => false;
      this.webContents.getURL = () => "";
      this.webContents.focus = () => {};
      this.webContents.close = () => {};
      this.webContents.send = () => {};
      this.webContents.executeJavaScript = async () => {};
      views.push(this);
    }
    setBounds() {}
  }
  const nativeTheme = Object.assign(new EventEmitter(), { shouldUseDarkColors: false });
  return {
    electron: {
      app: { isPackaged: false },
      BrowserWindow: FakeWindow,
      WebContentsView: FakeView,
      nativeTheme,
      protocol: {},
      session: {
        defaultSession: {
          setPermissionRequestHandler: () => {},
          setPermissionCheckHandler: () => {},
          cookies: { get: async () => [], remove: async () => {} },
        },
      },
      shell: {},
      Menu: {},
      Tray: class {},
      dialog: {},
      ipcMain: {},
      net: {},
      Notification: class {},
    },
    windows,
    views,
  };
}

function makeWindows() {
  const fake = fakeElectron();
  const ctx = {
    REPO_ROOT: "/repo",
    UI_SCHEME: "neha",
    LAUNCHER_URL: "neha://ui/desktop.html",
    SPACES_URL: "neha://ui/spaces.html",
    model: { remotes: [], keepRunningNoticeSeen: false },
    spaces: new Map(),
    rootActive: false,
    activeKey: null,
    launcherView: undefined,
    pickerView: undefined,
    rootView: undefined,
    errorView: undefined,
    errorTarget: null,
    rootLoadError: null,
    rootOrigin: null,
    rootReturnKey: null,
    pickerOpen: false,
    installMenu: () => {},
    layout: () => {},
    maybeCapture: () => {},
    refreshSystemLocale: () => {},
    setOnline: () => {},
    effectiveLocale: () => "en-US",
    showMainWindow: () => {},
    log: () => {},
    labelFor: () => "Space",
    writeModel: (next) => {
      ctx.model = next;
      return next;
    },
    markKeepRunningNoticeSeen: () => {
      if (ctx.model.keepRunningNoticeSeen === true) return false;
      ctx.writeModel(selection.setKeepRunningNoticeSeen(ctx.model, true));
      return true;
    },
  };
  const lib = {
    URL,
    hidesOnClose: () => false,
    logs: { redactUrl: String },
    parseSpaceTitle: () => null,
    path,
    process: { platform: "linux", env: {} },
    selection: {
      LOCAL_KEY: selection.LOCAL_KEY,
      originKey: (value) => {
        try {
          return new URL(String(value)).origin;
        } catch {
          return null;
        }
      },
      canonicalLocalRedirect: () => false,
      savedRootFor: () => null,
      canonicalRootLogin: () => false,
      settledRemoteUrl: () => null,
      normalizedRoot: (value) => {
        try {
          return new URL(String(value)).origin;
        } catch {
          return null;
        }
      },
      singleOriginRootFor: () => null,
      isConsolePath: () => false,
      addressOf: () => null,
      setRemoteBootstrap: (saved) => saved,
      withRemote: selection.withRemote,
    },
    send: () => {},
    spaceKey: () => null,
  };
  const windows = createWindows({ ctx, electron: fake.electron, lib });
  ctx.createView = windows.createView;
  ctx.liveView = windows.liveView;
  ctx.removeView = windows.removeView;
  ctx.allViews = windows.allViews;
  ctx.attach = windows.attach;
  ctx.applyWindowTitle = windows.applyWindowTitle;
  ctx.notePage = windows.notePage;
  ctx.pushAttention = windows.pushAttention;
  ctx.evictBeyondCap = windows.evictBeyondCap;
  ctx.retryLoadError = windows.retryLoadError;
  ctx.showLauncher = windows.showLauncher;
  ctx.showSpace = windows.showSpace;
  ctx.openRoot = windows.openRoot;
  ctx.watchTitle = windows.watchTitle;
  return { windows, ctx, fake };
}

function history({ activeIndex, entries, calls }) {
  return {
    getActiveIndex: () => activeIndex,
    length: () => entries.length,
    getEntryAtIndex: (index) => entries[index] ?? null,
    goBack: () => calls.push("back"),
    goForward: () => calls.push("forward"),
  };
}

function spaceEntry(url) {
  const origin = new URL(url).origin;
  return {
    key: origin,
    view: null,
    origin,
    url,
    waiting: 0,
    online: true,
    lastUsed: 0,
  };
}

function activeSpace({
  currentUrl = "https://space.example/settings/account",
  activeIndex = 0,
  entries = [],
  calls = [],
} = {}) {
  const { windows, ctx, fake } = makeWindows();
  const entry = spaceEntry("https://space.example/");
  entry.view = windows.createView(entry.url, entry, "space", null);
  const contents = entry.view.webContents;
  contents.getURL = () => currentUrl;
  contents.navigationHistory = history({ activeIndex, entries, calls });
  ctx.spaces.set(entry.key, entry);
  ctx.activeKey = entry.key;
  return { windows, ctx, entry, contents, calls, fake };
}

function menuItems(menu) {
  const found = [];
  for (const item of menu ?? []) {
    found.push(item);
    if (Array.isArray(item.submenu)) found.push(...menuItems(item.submenu));
  }
  return found;
}

test("Space back navigation stops at the bottom of the history stack", () => {
  const bottom = activeSpace({
    activeIndex: 0,
    entries: [{ url: "https://space.example/" }],
  });
  assert.equal(bottom.windows.goBack(), false);
  assert.equal(bottom.windows.goBack(), false);
  assert.deepEqual(bottom.calls, []);

  // The entry before the first one does not exist even when more entries follow.
  const missing = activeSpace({
    activeIndex: 0,
    entries: [{ url: "https://space.example/" }, { url: "https://space.example/settings/account" }],
  });
  assert.equal(missing.windows.goBack(), false);
  assert.deepEqual(missing.calls, []);

  // Forward stops at the end of the stack.
  const top = activeSpace({
    activeIndex: 1,
    entries: [{ url: "https://space.example/" }, { url: "https://space.example/settings/account" }],
  });
  assert.equal(top.windows.goForward(), false);
  assert.equal(top.windows.goForward(), false);
  assert.deepEqual(top.calls, []);
});

test("Space history guard rejects auth, login, console, cross-origin, trusted, and blank entries", () => {
  const currentUrl = "https://space.example/settings/account";
  const rejected = [
    "https://space.example/__auth",
    "https://space.example/login",
    "https://space.example/console",
    "https://evil.example/",
    "neha://ui/desktop.html",
    "data:text/html,<main>hi</main>",
    "about:blank",
    "",
  ];
  for (const url of rejected) {
    const back = activeSpace({
      currentUrl,
      activeIndex: 1,
      entries: [{ url }, { url: currentUrl }],
    });
    assert.equal(back.windows.goBack(), false, `back rejects ${JSON.stringify(url)}`);
    assert.deepEqual(back.calls, [], `back never calls goBack for ${JSON.stringify(url)}`);

    const forward = activeSpace({
      currentUrl,
      activeIndex: 0,
      entries: [{ url: currentUrl }, { url }],
    });
    assert.equal(forward.windows.goForward(), false, `forward rejects ${JSON.stringify(url)}`);
    assert.deepEqual(forward.calls, [], `forward never calls goForward for ${JSON.stringify(url)}`);
  }
});

test("Space history guard allows same-origin / and /settings pages and falls back to the Space origin", () => {
  const currentUrl = "https://space.example/settings/account";
  const allowed = [
    "https://space.example/",
    "https://space.example/settings",
    "https://space.example/settings/members",
  ];
  for (const url of allowed) {
    const back = activeSpace({
      currentUrl,
      activeIndex: 1,
      entries: [{ url }, { url: currentUrl }],
    });
    assert.equal(back.windows.goBack(), true, `back allows ${url}`);
    assert.deepEqual(back.calls, ["back"]);

    const forward = activeSpace({
      currentUrl,
      activeIndex: 0,
      entries: [{ url: currentUrl }, { url }],
    });
    assert.equal(forward.windows.goForward(), true, `forward allows ${url}`);
    assert.deepEqual(forward.calls, ["forward"]);
  }

  // An empty page URL falls back to the Space entry's own origin.
  const fallback = activeSpace({
    currentUrl: "",
    activeIndex: 1,
    entries: [{ url: "https://space.example/" }, { url: "https://space.example/settings/members" }],
  });
  assert.equal(fallback.windows.goBack(), true);
  assert.deepEqual(fallback.calls, ["back"]);
});

test("Space history navigation ignores non-Space views and missing history APIs", () => {
  // Launcher, root, and trusted error views never navigate even with history.
  const launcher = makeWindows();
  const launcherView = launcher.windows.createView("neha://ui/desktop.html");
  const launcherCalls = [];
  launcherView.webContents.getURL = () => "https://space.example/settings/account";
  launcherView.webContents.navigationHistory = history({
    activeIndex: 1,
    entries: [{ url: "https://space.example/" }, { url: "https://space.example/settings/account" }],
    calls: launcherCalls,
  });
  launcher.ctx.launcherView = launcherView;
  launcher.ctx.activeKey = launcher.ctx.LAUNCHER_KEY;
  assert.equal(launcher.windows.goBack(), false);
  assert.equal(launcher.windows.goForward(), false);
  assert.deepEqual(launcherCalls, []);

  const root = makeWindows();
  const rootView = root.windows.createView("https://root.example/", null, "root");
  const rootCalls = [];
  rootView.webContents.getURL = () => "https://space.example/settings/account";
  rootView.webContents.navigationHistory = history({
    activeIndex: 1,
    entries: [{ url: "https://space.example/" }, { url: "https://space.example/settings/account" }],
    calls: rootCalls,
  });
  root.ctx.rootView = rootView;
  root.ctx.rootActive = true;
  root.ctx.activeKey = null;
  assert.equal(root.windows.goBack(), false);
  assert.deepEqual(rootCalls, []);

  const space = activeSpace({
    activeIndex: 1,
    entries: [{ url: "https://space.example/" }, { url: "https://space.example/settings/account" }],
  });
  const errorView = space.windows.createView("neha://ui/desktop.html", null, "trusted");
  errorView.webContents.navigationHistory = history({
    activeIndex: 1,
    entries: [{ url: "https://space.example/" }, { url: "https://space.example/settings/account" }],
    calls: space.calls,
  });
  space.ctx.errorView = errorView;
  space.ctx.errorTarget = { kind: "space", key: space.entry.key };
  assert.equal(space.windows.goBack(), false);
  assert.deepEqual(space.calls, []);

  // A Space view without navigationHistory fails closed.
  const missing = activeSpace();
  missing.contents.navigationHistory = undefined;
  assert.equal(missing.windows.goBack(), false);
  assert.equal(missing.windows.goForward(), false);
});

test("buildMenuTemplate binds Back and Forward accelerators per platform and invokes callbacks", () => {
  for (const [platform, backAccelerator, forwardAccelerator] of [
    ["darwin", "Command+[", "Command+]"],
    ["win32", "Alt+Left", "Alt+Right"],
    ["linux", "Alt+Left", "Alt+Right"],
  ]) {
    const calls = [];
    const menu = buildMenuTemplate({
      platform,
      locale: "en-US",
      onBack: () => calls.push("back"),
      onForward: () => calls.push("forward"),
    });
    const items = menuItems(menu);
    const backItem = items.find((item) => item.label === "Back");
    const forwardItem = items.find((item) => item.label === "Forward");
    assert.ok(backItem, `${platform} has a Back item`);
    assert.ok(forwardItem, `${platform} has a Forward item`);
    assert.equal(backItem.accelerator, backAccelerator, platform);
    assert.equal(forwardItem.accelerator, forwardAccelerator, platform);
    backItem.click();
    forwardItem.click();
    assert.deepEqual(calls, ["back", "forward"], platform);
  }

  const zh = menuItems(
    buildMenuTemplate({
      platform: "darwin",
      locale: "zh-CN",
      onBack: () => {},
      onForward: () => {},
    }),
  );
  assert.ok(zh.some((item) => item.label === "后退"));
  assert.ok(zh.some((item) => item.label === "前进"));
});

test("window app-command and swipe route through the guarded Space helper", () => {
  const currentUrl = "https://space.example/settings/account";
  const { windows, ctx, contents, calls } = activeSpace({
    currentUrl,
    activeIndex: 1,
    entries: [{ url: "https://space.example/" }, { url: currentUrl }],
  });
  windows.createWindow();
  const window = ctx.mainWindow;

  let prevented = 0;
  window.emit("app-command", { preventDefault: () => (prevented += 1) }, "browser-backward");
  assert.equal(prevented, 1);
  assert.deepEqual(calls, ["back"]);

  // A blocked command leaves the event unprevented.
  calls.length = 0;
  contents.navigationHistory = history({
    activeIndex: 1,
    entries: [{ url: "https://space.example/__auth" }, { url: currentUrl }],
    calls,
  });
  window.emit("app-command", { preventDefault: () => (prevented += 1) }, "browser-backward");
  assert.equal(prevented, 1);
  assert.deepEqual(calls, []);

  contents.navigationHistory = history({
    activeIndex: 0,
    entries: [{ url: currentUrl }, { url: "https://space.example/settings/members" }],
    calls,
  });
  window.emit("app-command", { preventDefault: () => (prevented += 1) }, "browser-forward");
  assert.equal(prevented, 2);
  assert.deepEqual(calls, ["forward"]);

  // macOS swipe: left moves forward, right moves back.
  calls.length = 0;
  contents.navigationHistory = history({
    activeIndex: 1,
    entries: [{ url: "https://space.example/" }, { url: currentUrl }],
    calls,
  });
  window.emit("swipe", {}, "right");
  assert.deepEqual(calls, ["back"]);

  calls.length = 0;
  contents.navigationHistory = history({
    activeIndex: 0,
    entries: [{ url: currentUrl }, { url: "https://space.example/settings/members" }],
    calls,
  });
  window.emit("swipe", {}, "left");
  assert.deepEqual(calls, ["forward"]);
});

test("tray installMenu wires Back and Forward to the window history helpers", (t) => {
  const main = createTestShell(t, { platform: "linux" });
  const calls = [];
  main.ctx.goBack = () => {
    calls.push("back");
    return true;
  };
  main.ctx.goForward = () => {
    calls.push("forward");
    return true;
  };
  main.ctx.installMenu();
  const items = menuItems(main.menu());
  const backItem = items.find((item) => item.label === "Back");
  const forwardItem = items.find((item) => item.label === "Forward");
  assert.ok(backItem);
  assert.ok(forwardItem);
  backItem.click();
  forwardItem.click();
  assert.deepEqual(calls, ["back", "forward"]);
});
