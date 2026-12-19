// The desktop shell's window surface: the theme-aware first frame and the
// readable fallback page a failed load leaves in place of a blank window.
const assert = require("node:assert/strict");
const { EventEmitter } = require("node:events");
const path = require("node:path");
const { test } = require("node:test");

const createWindows = require("../src/windows");
const { messages } = require("../src/i18n");
const selection = require("../src/selection");

function fakeElectron({ dark = false, notificationSupported = true } = {}) {
  const windows = [];
  const views = [];
  const notifications = [];
  class FakeNotification {
    constructor(options) {
      this.options = options;
      this.handlers = new Map();
      this.shown = false;
      notifications.push(this);
    }
    static isSupported() {
      return notificationSupported;
    }
    on(name, handler) {
      this.handlers.set(name, handler);
      return this;
    }
    show() {
      this.shown = true;
    }
  }
  class FakeWindow extends EventEmitter {
    constructor(options) {
      super();
      this.options = options;
      this.hidden = false;
      this.contentView = {
        addChildView: () => {},
        removeChildView: () => {},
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
      Notification: FakeNotification,
    },
    windows,
    views,
    notifications,
  };
}

function makeWindows({
  dark = false,
  locale = "en-US",
  electron,
  hidesOnClose = () => false,
  platform = "linux",
  model = { remotes: [], keepRunningNoticeSeen: false },
  noticeSupported = true,
} = {}) {
  const fake = fakeElectron({ dark, notificationSupported: noticeSupported });
  const online = [];
  const ctx = {
    REPO_ROOT: "/repo",
    UI_SCHEME: "neha",
    model,
    installMenu: () => {},
    layout: () => {},
    refreshSystemLocale: () => {},
    setOnline: (entry, value) => online.push({ entry, value }),
    effectiveLocale: () => locale,
    showMainWindow: () => {},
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
    hidesOnClose,
    logs: { redactUrl: String },
    parseSpaceTitle: () => null,
    path,
    process: { platform, env: {} },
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
  assert.equal(
    html.includes("https://down.example"),
    false,
    "the failed URL stays out of the page",
  );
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

test("closing the window to the tray explains once that Neha keeps running", () => {
  const first = makeWindows({ locale: "en-US", platform: "darwin", hidesOnClose: () => true });
  first.windows.createWindow();
  const event = () => ({
    prevented: false,
    preventDefault() {
      this.prevented = true;
    },
  });

  const closed = event();
  first.ctx.mainWindow.emit("close", closed);
  assert.equal(closed.prevented, true);
  assert.equal(first.ctx.mainWindow.hidden, true);
  assert.equal(first.fake.notifications.length, 1);
  const copy = messages("en-US");
  assert.deepEqual(first.fake.notifications[0].options, {
    title: copy.keepRunningNoticeTitle,
    body: copy.keepRunningNoticeBody,
  });
  assert.equal(first.fake.notifications[0].shown, true);
  assert.equal(first.ctx.model.keepRunningNoticeSeen, true);

  const again = event();
  first.ctx.mainWindow.emit("close", again);
  assert.equal(again.prevented, true);
  assert.equal(first.fake.notifications.length, 1, "a second close stays quiet");

  // A relaunch reads the persisted marker and shows nothing.
  const relaunched = makeWindows({
    model: first.ctx.model,
    locale: "en-US",
    platform: "darwin",
    hidesOnClose: () => true,
  });
  relaunched.windows.createWindow();
  relaunched.ctx.mainWindow.emit("close", event());
  assert.equal(relaunched.fake.notifications.length, 0);

  // The copy follows the active locale.
  const chinese = makeWindows({ locale: "zh-CN", platform: "win32", hidesOnClose: () => true });
  chinese.windows.createWindow();
  chinese.ctx.mainWindow.emit("close", event());
  const zh = messages("zh-CN");
  assert.equal(chinese.fake.notifications.length, 1);
  assert.deepEqual(chinese.fake.notifications[0].options, {
    title: zh.keepRunningNoticeTitle,
    body: zh.keepRunningNoticeBody,
  });
  assert.equal(zh.keepRunningNoticeTitle, "Neha 仍在运行");
});

test("the keep-running notice never shows when closing quits or notices are unsupported", () => {
  const closing = makeWindows({ hidesOnClose: () => false });
  closing.windows.createWindow();
  const closed = {
    prevented: false,
    preventDefault() {
      this.prevented = true;
    },
  };
  closing.ctx.mainWindow.emit("close", closed);
  assert.equal(closed.prevented, false);
  assert.equal(closing.fake.notifications.length, 0);
  assert.equal(closing.ctx.model.keepRunningNoticeSeen, false, "no notice means no spent marker");

  const unsupported = makeWindows({
    hidesOnClose: () => true,
    platform: "darwin",
    noticeSupported: false,
  });
  unsupported.windows.createWindow();
  unsupported.ctx.mainWindow.emit("close", { preventDefault() {} });
  assert.equal(unsupported.fake.notifications.length, 0);
  assert.equal(
    unsupported.ctx.model.keepRunningNoticeSeen,
    false,
    "an unsupported platform keeps the marker for later",
  );
});
