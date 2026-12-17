// The desktop shell's window surface: the theme-aware first frame and the
// readable fallback page a failed load leaves in place of a blank window.
const assert = require("node:assert/strict");
const { EventEmitter } = require("node:events");
const path = require("node:path");
const { test } = require("node:test");

const createWindows = require("../src/windows");

function fakeElectron({ dark = false } = {}) {
  const windows = [];
  const views = [];
  class FakeWindow extends EventEmitter {
    constructor(options) {
      super();
      this.options = options;
      this.contentView = {
        addChildView: () => {},
        removeChildView: () => {},
      };
      windows.push(this);
    }
    isDestroyed() {
      return false;
    }
    show() {}
    focus() {}
    getContentSize() {
      return [1200, 800];
    }
    setTitle() {}
  }
  class FakeView {
    constructor(options) {
      this.options = options;
      this.webContents = new EventEmitter();
      this.webContents.loads = [];
      this.webContents.loadURL = async (url) => {
        this.webContents.loads.push(url);
      };
      this.webContents.setWindowOpenHandler = () => {};
      this.webContents.isDestroyed = () => false;
      this.webContents.focus = () => {};
      this.webContents.close = () => {};
      this.webContents.getURL = () => "";
      this.webContents.send = () => {};
      views.push(this);
    }
    setBounds() {}
  }
  return {
    electron: {
      app: { isPackaged: false },
      BrowserWindow: FakeWindow,
      WebContentsView: FakeView,
      nativeTheme: { shouldUseDarkColors: dark },
      protocol: {},
      session: {
        defaultSession: {
          setPermissionRequestHandler: () => {},
          cookies: { get: async () => [], remove: async () => {} },
        },
      },
      shell: {},
      Menu: {},
      Tray: class {},
      dialog: {},
      ipcMain: {},
      net: {},
    },
    windows,
    views,
  };
}

function makeWindows({ dark = false, locale = "en-US", electron } = {}) {
  const fake = fakeElectron({ dark });
  const online = [];
  const ctx = {
    REPO_ROOT: "/repo",
    UI_SCHEME: "neha",
    model: { remotes: [] },
    installMenu: () => {},
    layout: () => {},
    refreshSystemLocale: () => {},
    setOnline: (entry, value) => online.push({ entry, value }),
    effectiveLocale: () => locale,
  };
  const lib = {
    URL,
    hidesOnClose: () => false,
    logs: { redactUrl: String },
    parseSpaceTitle: () => null,
    path,
    process: { platform: "linux", env: {} },
    selection: {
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
      normalizedRoot: () => null,
    },
    send: () => {},
    spaceKey: () => null,
  };
  const windows = createWindows({ ctx, electron: electron ?? fake.electron, lib });
  return { windows, ctx, fake, online };
}

test("the window's first frame follows the operating system's theme", () => {
  for (const [dark, expected] of [
    [true, "#0d0d0d"],
    [false, "#ffffff"],
  ]) {
    const { windows, ctx } = makeWindows({ dark });
    windows.createWindow();
    assert.equal(ctx.mainWindow.options.backgroundColor, expected);
  }
});

test("a main-frame load failure leaves a readable page and never loops or leaks the URL", () => {
  const { windows, ctx, fake } = makeWindows({ locale: "en-US" });
  const view = windows.createView("neha://ui/desktop.html");
  const contents = view.webContents;

  contents.emit("did-fail-load", {}, -105, "ERR_NAME_NOT_RESOLVED", "https://down.example/", false);
  contents.emit("did-fail-load", {}, -3, "ERR_ABORTED", "https://down.example/", true);
  assert.equal(contents.loads.length, 0, "subframe and aborted failures keep the current page");

  contents.emit(
    "did-fail-load",
    {},
    -105,
    "ERR_NAME_NOT_RESOLVED",
    "https://down.example/?secret=one-time",
    true,
  );
  assert.equal(contents.loads.length, 1);
  const fallback = contents.loads[0];
  assert.ok(fallback.startsWith("data:text/html;charset=utf-8,"));
  const html = decodeURIComponent(fallback.slice("data:text/html;charset=utf-8,".length));
  assert.match(html, /role="alert"/);
  assert.match(html, /This page could not open/);
  assert.match(html, /Neha could not load this page\./);
  assert.match(
    html,
    /<meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'">/,
  );
  assert.equal(html.includes("https://down.example"), false, "the failed URL stays out of the page");
  assert.equal(html.includes("ERR_"), false, "protocol diagnostics stay out of the page");
  assert.equal(/[!！]/.test(html.replace(/^<!doctype html>/, "")), false);

  // The fallback page itself failing must not trigger another fallback.
  contents.emit("did-fail-load", {}, -2, "ERR_FAILED", fallback, true);
  assert.equal(contents.loads.length, 1);

  ctx.effectiveLocale = () => "zh-CN";
  // A fresh view picks up the active language for its fallback copy.
  const chinese = windows.createView("neha://ui/spaces.html");
  chinese.webContents.emit("did-fail-load", {}, -105, "ERR_NAME_NOT_RESOLVED", "https://x/", true);
  const chineseHtml = decodeURIComponent(
    chinese.webContents.loads[0].slice("data:text/html;charset=utf-8,".length),
  );
  assert.match(chineseHtml, /无法打开此页面/);
  assert.match(chineseHtml, /Neha 无法加载此页面。/);
  assert.equal(fake.views.length, 2);
});

test("the fallback page follows the operating system's dark ground", () => {
  const { windows } = makeWindows({ dark: true });
  const view = windows.createView("neha://ui/desktop.html");
  view.webContents.emit("did-fail-load", {}, -105, "ERR_NAME_NOT_RESOLVED", "https://x/", true);
  const html = decodeURIComponent(
    view.webContents.loads[0].slice("data:text/html;charset=utf-8,".length),
  );
  assert.match(html, /--err-ground: #0a0a0a/);
  assert.match(html, /color-scheme: dark/);
});

test("the fallback page neither settles a Space address nor marks it online", () => {
  const { windows, online } = makeWindows();
  const entry = { key: "https://space.example", origin: "https://space.example", waiting: 0 };
  windows.notePage(entry, "data:text/html;charset=utf-8,%3Cmain%3E");
  assert.equal(online.length, 0);
  assert.equal(entry.origin, "https://space.example");

  windows.notePage(entry, "https://space.example/");
  assert.deepEqual(online, [{ entry, value: true }]);
  assert.equal(entry.origin, "https://space.example");
});
