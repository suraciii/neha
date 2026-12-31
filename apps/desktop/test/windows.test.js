// The desktop shell's window surface: the theme-aware first frame and the
// readable fallback page a failed load leaves in place of a blank window.
const assert = require("node:assert/strict");
const { EventEmitter } = require("node:events");
const path = require("node:path");
const { test } = require("node:test");

const createWindows = require("../src/windows");
const { messages } = require("../src/i18n");
const selection = require("../src/selection");

function fakeElectron({ dark = false, notificationSupported = true, shell = {} } = {}) {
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
  const nativeTheme = Object.assign(new EventEmitter(), { shouldUseDarkColors: dark });
  class FakeWindow extends EventEmitter {
    constructor(options) {
      super();
      this.options = options;
      this.backgroundColor = options.backgroundColor;
      this.backgroundColors = [];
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
    setBackgroundColor(color) {
      this.backgroundColor = color;
      this.backgroundColors.push(color);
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
      this.webContents.setWindowOpenHandler = (handler) => {
        this.windowOpenHandler = handler;
      };
      this.webContents.isDestroyed = () => false;
      this.webContents.focus = () => {};
      this.webContents.close = () => {};
      this.webContents.getURL = () => "";
      this.webContents.send = () => {};
      this.webContents.backgroundThrottling = [];
      this.webContents.setBackgroundThrottling = (allowed) => {
        this.webContents.backgroundThrottling.push(allowed);
      };
      this.webContents.scripts = [];
      this.webContents.executeJavaScript = async (script) => {
        this.webContents.scripts.push(script);
      };
      views.push(this);
    }
    setBounds() {}
  }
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
      shell,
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
  shell = {},
} = {}) {
  const fake = fakeElectron({ dark, notificationSupported: noticeSupported, shell });
  const online = [];
  const ctx = {
    REPO_ROOT: "/repo",
    UI_SCHEME: "neha",
    LAUNCHER_URL: "neha://ui/desktop.html",
    SPACES_URL: "neha://ui/spaces.html",
    model,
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
    setOnline: (entry, value) => online.push({ entry, value }),
    effectiveLocale: () => locale,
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
    hidesOnClose,
    logs: { redactUrl: String },
    parseSpaceTitle: () => null,
    path,
    process: { platform, env: {} },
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
      addressOf: (saved, key) => {
        const remote = saved.remotes?.find((entry) => new URL(entry.url).origin === key);
        return remote?.url ?? null;
      },
      setRemoteBootstrap: (saved) => saved,
      withRemote: selection.withRemote,
    },
    send: () => {},
    spaceKey: () => null,
  };
  const windows = createWindows({ ctx, electron: electron ?? fake.electron, lib });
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
  return { windows, ctx, fake, online };
}

test("the window's first frame follows the operating system's theme", () => {
  for (const [dark, expected] of [
    [true, "#0a0a0a"],
    [false, "#ffffff"],
  ]) {
    const { windows, ctx } = makeWindows({ dark });
    windows.createWindow();
    assert.equal(ctx.mainWindow.options.backgroundColor, expected);
  }
});

test("the window updates its background when the operating system theme changes and cleans up on close", () => {
  const { windows, ctx, fake } = makeWindows({ dark: false });
  const { nativeTheme } = fake.electron;
  windows.createWindow();
  const firstWindow = ctx.mainWindow;
  assert.equal(firstWindow.backgroundColor, "#ffffff");
  assert.equal(nativeTheme.listenerCount("updated"), 1);

  nativeTheme.shouldUseDarkColors = true;
  nativeTheme.emit("updated");
  assert.equal(firstWindow.backgroundColor, "#0a0a0a");

  nativeTheme.shouldUseDarkColors = false;
  nativeTheme.emit("updated");
  assert.equal(firstWindow.backgroundColor, "#ffffff");
  assert.deepEqual(firstWindow.backgroundColors, ["#0a0a0a", "#ffffff"]);

  firstWindow.emit("closed");
  assert.equal(ctx.mainWindow, null);
  assert.equal(nativeTheme.listenerCount("updated"), 0);

  nativeTheme.shouldUseDarkColors = true;
  nativeTheme.emit("updated");
  assert.deepEqual(
    firstWindow.backgroundColors,
    ["#0a0a0a", "#ffffff"],
    "closed windows stop receiving theme updates",
  );

  windows.createWindow();
  assert.equal(ctx.mainWindow.backgroundColor, "#0a0a0a");
  assert.equal(nativeTheme.listenerCount("updated"), 1, "recreating the window does not leak");
  ctx.mainWindow.emit("closed");
  assert.equal(nativeTheme.listenerCount("updated"), 0);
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

test("hiding the window to the tray tells every Space page to stop dictation", async () => {
  const { windows, ctx } = makeWindows({
    platform: "darwin",
    hidesOnClose: () => true,
  });
  windows.createWindow();
  const first = spaceEntry("https://one.example");
  first.view = windows.createView(first.url, first, "space", null);
  const second = spaceEntry("https://two.example");
  second.view = windows.createView(second.url, second, "space", null);
  const closed = spaceEntry("https://closed.example");
  closed.view = windows.createView(closed.url, closed, "space", null);
  closed.view.webContents.isDestroyed = () => true;
  const launcher = windows.createView("neha://ui/desktop.html");
  const root = windows.createView("https://root.example/", null, "root");
  ctx.spaces.set(first.key, first);
  ctx.spaces.set(second.key, second);
  ctx.spaces.set(closed.key, closed);
  // A dispatch that rejects as the page goes away must not become unhandled.
  second.view.webContents.executeJavaScript = async (script) => {
    second.view.webContents.scripts.push(script);
    throw new Error("page went away");
  };

  let prevented = false;
  ctx.mainWindow.emit("close", {
    preventDefault() {
      prevented = true;
    },
  });
  await new Promise((resolve) => setImmediate(resolve));

  assert.equal(prevented, true);
  assert.equal(ctx.mainWindow.hidden, true);
  const script = `window.dispatchEvent(new Event("${createWindows.WINDOW_HIDDEN_EVENT}"))`;
  assert.deepEqual(first.view.webContents.scripts, [script]);
  assert.deepEqual(second.view.webContents.scripts, [script]);
  assert.deepEqual(closed.view.webContents.scripts, []);
  assert.deepEqual(launcher.webContents.scripts, []);
  assert.deepEqual(root.webContents.scripts, []);

  // A window that really closes on Linux does not dispatch the hide event.
  const quitting = makeWindows({ hidesOnClose: () => false });
  quitting.windows.createWindow();
  const entry = spaceEntry("https://quitting.example");
  entry.view = quitting.windows.createView(entry.url, entry, "space", null);
  quitting.ctx.spaces.set(entry.key, entry);
  quitting.ctx.mainWindow.emit("close", { preventDefault() {} });
  assert.deepEqual(entry.view.webContents.scripts, []);
});

test("app-level hide and switching views stop dictation in the old Space view", async () => {
  const { windows, ctx } = makeWindows({ hidesOnClose: () => true });
  windows.createWindow();
  const first = spaceEntry("https://one.example");
  first.view = windows.createView(first.url, first, "space", null);
  const second = spaceEntry("https://two.example");
  second.view = windows.createView(second.url, second, "space", null);
  ctx.spaces.set(first.key, first);
  ctx.spaces.set(second.key, second);
  const script = `window.dispatchEvent(new Event("${createWindows.WINDOW_HIDDEN_EVENT}"))`;

  // macOS Hide (Cmd+H) and other app-level hides emit "hide" without the
  // close-to-tray path, yet the microphone must still be released.
  ctx.mainWindow.emit("hide");
  await new Promise((resolve) => setImmediate(resolve));
  assert.deepEqual(first.view.webContents.scripts, [script]);
  assert.deepEqual(second.view.webContents.scripts, [script]);

  first.view.webContents.scripts.length = 0;
  second.view.webContents.scripts.length = 0;
  // Showing another view detaches the old Space view; its recording stops.
  windows.attach(second.view);
  await new Promise((resolve) => setImmediate(resolve));
  assert.deepEqual(first.view.webContents.scripts, [script]);
  assert.deepEqual(second.view.webContents.scripts, []);
});

function spaceEntry(key, url = `${key}/`) {
  return {
    key,
    view: null,
    origin: key,
    url,
    waiting: 0,
    online: true,
    lastUsed: 0,
  };
}

function failSpace(entry, failedUrl = entry.url) {
  entry.view.webContents.emit("did-fail-load", {}, -105, "ERR_NAME_NOT_RESOLVED", failedUrl, true);
}

test("an active Space failure shows the trusted error page without the failed address", async () => {
  const { windows, ctx, fake } = makeWindows({ locale: "en-US" });
  windows.createWindow();
  const entry = spaceEntry("https://down.example");
  entry.view = windows.createView(entry.url, entry, "space", null);
  ctx.spaces.set(entry.key, entry);
  ctx.activeKey = entry.key;
  ctx.attach(entry.view);

  const failedUrl = "https://down.example/secret?token=one-time";
  failSpace(entry, failedUrl);

  assert.deepEqual(entry.loadError, { failedUrl });
  assert.ok(ctx.errorView, "the trusted error view is created");
  assert.deepEqual(ctx.errorView.options.webPreferences.additionalArguments, []);
  assert.equal(windows.activeView(), ctx.errorView);
  assert.deepEqual(ctx.errorTarget, { kind: "space", key: entry.key });
  assert.equal(ctx.mainWindow.children.includes(ctx.errorView), true);
  assert.equal(ctx.mainWindow.children.includes(entry.view), false);
  const loaded = ctx.errorView.webContents.loads[0];
  const parsed = new URL(loaded);
  assert.equal(parsed.protocol, "neha:");
  assert.equal(parsed.hostname, "ui");
  assert.equal(parsed.pathname, "/desktop.html");
  assert.equal(parsed.searchParams.get("load-error"), "1");
  assert.equal(parsed.searchParams.get("locale"), "en-US");
  for (const leaked of ["down.example", "secret", "one-time", "ERR_"]) {
    assert.equal(loaded.includes(leaked), false, `${leaked} stays out of the error page`);
  }
  assert.equal(entry.view.webContents.loads.length, 0, "the Space keeps its own page");
  assert.equal(fake.views.length, 2);

  const reopened = [];
  ctx.showSpace = async (key) => {
    reopened.push(key);
  };
  assert.equal(await windows.retryLoadError(), true);
  assert.deepEqual(reopened, [entry.key]);
});

test("a background Space failure is recorded without replacing the active view", () => {
  const { windows, ctx, fake } = makeWindows();
  windows.createWindow();
  const active = spaceEntry("https://active.example");
  active.view = windows.createView(active.url, active, "space", null);
  const hidden = spaceEntry("https://hidden.example");
  hidden.view = windows.createView(hidden.url, hidden, "space", null);
  ctx.spaces.set(active.key, active);
  ctx.spaces.set(hidden.key, hidden);
  ctx.activeKey = active.key;
  ctx.attach(active.view);

  failSpace(hidden);

  assert.deepEqual(hidden.loadError, { failedUrl: "https://hidden.example/" });
  assert.equal(ctx.errorView, undefined);
  assert.ok(ctx.errorTarget === null || ctx.errorTarget === undefined);
  assert.equal(windows.activeView(), active.view);
  assert.equal(ctx.mainWindow.children.includes(active.view), true);
  assert.equal(hidden.view.webContents.loads.length, 0);
  assert.equal(fake.views.length, 2);
});

test("a trusted error page that fails falls back to the static fallback page", () => {
  const { windows, ctx } = makeWindows({ locale: "en-US" });
  windows.createWindow();
  const entry = spaceEntry("https://down.example");
  entry.view = windows.createView(entry.url, entry, "space", null);
  ctx.spaces.set(entry.key, entry);
  ctx.activeKey = entry.key;
  ctx.attach(entry.view);
  failSpace(entry);

  const errorView = ctx.errorView;
  errorView.webContents.emit(
    "did-fail-load",
    {},
    -2,
    "ERR_FAILED",
    errorView.webContents.loads[0],
    true,
  );

  assert.equal(errorView.webContents.loads.length, 2);
  const fallback = errorView.webContents.loads[1];
  assert.ok(fallback.startsWith("data:text/html;charset=utf-8,"));
  const html = decodeURIComponent(fallback.slice("data:text/html;charset=utf-8,".length));
  assert.match(html, /role="alert"/);
  assert.match(html, /This page could not open/);
  assert.equal(html.includes("down.example"), false);
  assert.equal(html.includes("ERR_"), false);
  assert.equal(/[!！]/.test(html.replace(/^<!doctype html>/, "")), false);
});

test("a failed deployment root uses the trusted error page and retries its address", async () => {
  const { windows, ctx } = makeWindows({ locale: "zh-CN" });
  windows.createWindow();
  ctx.rootOrigin = "https://root.example";
  ctx.rootView = windows.createView("https://root.example/", null, "root");
  ctx.rootActive = true;
  ctx.activeKey = null;
  ctx.attach(ctx.rootView);

  const failedUrl = "https://root.example/login?space=one";
  ctx.rootView.webContents.emit(
    "did-fail-load",
    {},
    -105,
    "ERR_NAME_NOT_RESOLVED",
    failedUrl,
    true,
  );

  assert.deepEqual(ctx.rootLoadError, { failedUrl });
  assert.deepEqual(ctx.errorTarget, { kind: "root" });
  assert.equal(windows.activeView(), ctx.errorView);
  const loaded = ctx.errorView.webContents.loads[0];
  assert.equal(loaded.includes("root.example"), false);
  assert.equal(loaded.includes("ERR_"), false);
  assert.equal(new URL(loaded).searchParams.get("locale"), "zh-CN");

  const opened = [];
  ctx.openRoot = async (...args) => {
    opened.push(args);
  };
  assert.equal(await windows.retryLoadError(), true);
  assert.deepEqual(opened, [["https://root.example", failedUrl, null, { rememberRoot: false }]]);
});

test("retrying a failed Space clears the error state and loads it again", async () => {
  const { windows, ctx } = makeWindows();
  ctx.model = {
    remotes: [{ url: "https://down.example/", addressMode: "subdomain" }],
    keepRunningNoticeSeen: false,
  };
  windows.createWindow();
  const entry = spaceEntry("https://down.example");
  entry.view = windows.createView(entry.url, entry, "space", null);
  ctx.spaces.set(entry.key, entry);
  ctx.activeKey = entry.key;
  ctx.attach(entry.view);
  failSpace(entry);
  assert.ok(ctx.errorView);

  await windows.showSpace(entry.key);

  assert.equal(ctx.errorTarget, null);
  assert.equal(windows.activeView(), entry.view);
  assert.equal(ctx.mainWindow.children.includes(entry.view), true);
  assert.equal(ctx.mainWindow.children.includes(ctx.errorView), false);
  assert.deepEqual(entry.view.webContents.loads, [entry.url]);

  entry.view.webContents.emit("did-navigate", {}, entry.url);
  assert.equal(entry.loadError, undefined, "a committed page clears the failure");
});

test("retrying a Space or deployment root that still fails reports false to the error page", async () => {
  const { windows, ctx } = makeWindows();
  ctx.model = {
    remotes: [{ url: "https://down.example/", addressMode: "subdomain" }],
    keepRunningNoticeSeen: false,
  };
  windows.createWindow();
  const entry = spaceEntry("https://down.example");
  entry.view = windows.createView(entry.url, entry, "space", null);
  ctx.spaces.set(entry.key, entry);
  ctx.activeKey = entry.key;
  ctx.attach(entry.view);
  failSpace(entry);
  entry.view.webContents.loadURL = async () => {
    throw new Error("ERR_CONNECTION_REFUSED");
  };

  assert.equal(await windows.retryLoadError(), false);
  assert.deepEqual(ctx.errorTarget, { kind: "space", key: entry.key });
  assert.equal(windows.activeView(), ctx.errorView);

  const rootCase = makeWindows();
  rootCase.windows.createWindow();
  rootCase.ctx.rootOrigin = "https://root.example";
  rootCase.ctx.rootView = rootCase.windows.createView("https://root.example/", null, "root");
  rootCase.ctx.rootActive = true;
  rootCase.ctx.activeKey = null;
  rootCase.ctx.attach(rootCase.ctx.rootView);
  rootCase.ctx.rootView.webContents.emit(
    "did-fail-load",
    {},
    -105,
    "ERR_NAME_NOT_RESOLVED",
    "https://root.example/login",
    true,
  );
  rootCase.ctx.rootView.webContents.loadURL = async () => {
    throw new Error("ERR_NAME_NOT_RESOLVED");
  };

  assert.equal(await rootCase.windows.retryLoadError(), false);
  assert.deepEqual(rootCase.ctx.errorTarget, { kind: "root" });
  assert.equal(rootCase.windows.activeView(), rootCase.ctx.errorView);
});

test("switching to the launcher detaches the error state", async () => {
  const { windows, ctx } = makeWindows();
  windows.createWindow();
  const entry = spaceEntry("https://down.example");
  entry.view = windows.createView(entry.url, entry, "space", null);
  ctx.spaces.set(entry.key, entry);
  ctx.activeKey = entry.key;
  ctx.attach(entry.view);
  failSpace(entry);
  assert.ok(ctx.errorView);

  windows.showLauncher();

  assert.equal(ctx.errorTarget, null);
  assert.equal(windows.activeView(), ctx.launcherView);
  assert.equal(ctx.mainWindow.children.includes(ctx.launcherView), true);
  assert.equal(ctx.mainWindow.children.includes(ctx.errorView), false);
  assert.equal(await windows.retryLoadError(), false);
});

test("the window open handler allows only HTTPS, loopback HTTP, and safe mailto links", async () => {
  const opened = [];
  const { windows } = makeWindows({
    shell: {
      openExternal: async (url) => {
        opened.push(url);
      },
    },
  });
  const view = windows.createView("https://space.example/", null, "space");
  const handler = view.windowOpenHandler;
  assert.equal(typeof handler, "function");

  const base = "https://example.com/";
  const maxLength = base + "a".repeat(4096 - base.length);
  const allowed = [
    "https://example.com/a?b=c",
    "http://localhost:3000/preview",
    "http://127.0.0.1:3000/",
    "http://[::1]:3000/",
    "http://preview.localhost:3000/",
    "mailto:user@example.com",
    "mailto:user@example.com?subject=Hello",
    "mailto:a@b?subject=x",
    "mailto:?subject=Hello",
    "mailto:a@b%2Cc@d",
    maxLength,
  ];
  for (const url of allowed) {
    assert.deepEqual(handler({ url }), { action: "deny" }, url);
  }
  await Promise.resolve();
  assert.deepEqual(opened, allowed);

  const refused = [
    "javascript:alert(1)",
    "data:text/html,hi",
    "file:///etc/passwd",
    "vbscript:msgbox(1)",
    "blob:https://example.com/a",
    "neha://ui/desktop.html",
    "cmd:calc",
    "ms-msdt:/id",
    "search-ms:query=x",
    "smb://server/share",
    "ftp://example.com/a",
    "ssh://host",
    "tel:+123",
    "http://example.com/a",
    "http://192.168.1.5/",
    "http://[::]/",
    "http://[::ffff:127.0.0.1]/",
    "http://0.0.0.0/",
    "http://127.0.0.2/",
    "http://.localhost/",
    "http://localhost./",
    "http://foo.localhost.evil.com/",
    "http://localhost@evil.com/",
    "http://user:pass@localhost/",
    "https://user:pass@example.com/",
    "https://",
    "mailto:",
    "mailto:user",
    "mailto:user name@example.com",
    "mailto://evil.com",
    "mailto://evil.com?subject=x",
    "mailto:///evil.com",
    "mailto:/foo",
    "mailto:\\foo",
    "mailto:-foo",
    "mailto:a@b,-x@y",
    "mailto:%2Dx@y?subject=1",
    "mailto:-x@y?subject=1",
    "mailto:a@b,//x@y",
    "mailto:a@b,",
    "mailto:a@b%2C-evil@x",
    "mailto:a@b%2c-evil@x?subject=1",
    "mailto:a@b%2C",
    "mailto:a@b%2C%2Ftmp@x",
    "mailto:a@b%ZZ",
    "mailto:a@b%2",
    "mailto:user@example.com%0aBcc:x@y.com",
    "mailto:user@example.com%0DBcc:x@y.com",
    "mailto:user@example.com%00",
    "mailto:us%09er@example.com",
    "https://example.com/\n",
    "https://example.com/\x7f",
    "https://example.com/\x00",
    "a".repeat(4097),
    "",
    "not a url",
    "//example.com/a",
    "///example.com",
    null,
    7,
  ];
  for (const url of refused) {
    assert.deepEqual(handler({ url }), { action: "deny" }, String(url));
  }
  await Promise.resolve();
  assert.equal(opened.length, allowed.length);
  assert.equal(windows.isAllowedExternalLink("a".repeat(4097)), false);
});

test("a failing external opener is contained", async () => {
  const { windows, ctx } = makeWindows({
    shell: {
      openExternal: async () => {
        throw new Error("no mail client");
      },
    },
  });
  const logs = [];
  ctx.log = (...args) => logs.push(args.join(" "));
  const view = windows.createView("https://space.example/", null, "space");

  view.windowOpenHandler({ url: "mailto:user@example.com" });
  await new Promise((resolve) => setImmediate(resolve));

  assert.ok(logs.some((line) => line.includes("could not open the external link")));
  assert.deepEqual(view.windowOpenHandler({ url: "https://example.com/" }), {
    action: "deny",
  });
});

test("a page load failure leaves the trusted error page in place after showSpace", async () => {
  const { windows, ctx } = makeWindows();
  ctx.model = {
    remotes: [{ url: "https://down.example/", addressMode: "subdomain" }],
    keepRunningNoticeSeen: false,
  };
  windows.createWindow();
  const entry = spaceEntry("https://down.example");
  entry.view = windows.createView(entry.url, entry, "space", null);
  entry.online = false;
  entry.view.webContents.loadURL = async (url) => {
    entry.view.webContents.loads.push(url);
    entry.view.webContents.emit("did-fail-load", {}, -105, "ERR_NAME_NOT_RESOLVED", url, true);
    throw new Error("ERR_NAME_NOT_RESOLVED");
  };
  ctx.spaces.set(entry.key, entry);

  await windows.showSpace(entry.key);

  assert.ok(ctx.errorView);
  assert.deepEqual(ctx.errorTarget, { kind: "space", key: entry.key });
  assert.deepEqual(entry.loadError, { failedUrl: entry.url });
  assert.equal(windows.activeView(), ctx.errorView);
});

test("a root load failure leaves the trusted error page in place after openRoot", async () => {
  const { windows, ctx } = makeWindows();
  windows.createWindow();
  const rootView = windows.createView("https://root.example/", null, "root");
  rootView.webContents.loadURL = async (url) => {
    rootView.webContents.loads.push(url);
    rootView.webContents.emit("did-fail-load", {}, -105, "ERR_NAME_NOT_RESOLVED", url, true);
    throw new Error("ERR_NAME_NOT_RESOLVED");
  };
  ctx.rootView = rootView;
  ctx.rootOrigin = "https://root.example";

  await windows.openRoot("https://root.example", "https://root.example/login", null, {
    rememberRoot: false,
  });

  assert.ok(ctx.errorView);
  assert.deepEqual(ctx.errorTarget, { kind: "root" });
  assert.deepEqual(ctx.rootLoadError, { failedUrl: "https://root.example/login" });
  assert.equal(windows.activeView(), ctx.errorView);
});

test("openRoot defaults to /console and normalizes a trailing slash on the root origin", async () => {
  const { windows, ctx } = makeWindows();
  ctx.rememberRoot = () => {};
  windows.createWindow();

  await windows.openRoot("https://root.example/");
  assert.equal(ctx.rootView.webContents.loads.at(-1), "https://root.example/console");

  await windows.openRoot("https://root.example", "https://root.example/invite#tok");
  assert.equal(ctx.rootView.webContents.loads.at(-1), "https://root.example/invite#tok");
});

test("a Space commit while the error page is showing restores the real page", () => {
  const { windows, ctx } = makeWindows();
  windows.createWindow();
  const entry = spaceEntry("https://recovered.example");
  entry.view = windows.createView(entry.url, entry, "space", null);
  const other = spaceEntry("https://other.example");
  other.view = windows.createView(other.url, other, "space", null);
  ctx.spaces.set(entry.key, entry);
  ctx.spaces.set(other.key, other);
  ctx.activeKey = entry.key;
  ctx.attach(entry.view);
  failSpace(entry);
  assert.equal(windows.activeView(), ctx.errorView);
  assert.deepEqual(ctx.errorTarget, { kind: "space", key: entry.key });

  // A background Space fails and recovers without disturbing the shown error.
  failSpace(other);
  assert.deepEqual(other.loadError, { failedUrl: other.url });
  assert.equal(windows.activeView(), ctx.errorView);
  other.view.webContents.emit("did-navigate", {}, other.url);
  assert.equal(other.loadError, undefined);
  assert.deepEqual(ctx.errorTarget, { kind: "space", key: entry.key });
  assert.equal(windows.activeView(), ctx.errorView);

  // The failed Space's own page committed again, so the error page yields.
  entry.view.webContents.emit("did-navigate", {}, entry.url);
  assert.equal(entry.loadError, undefined);
  assert.equal(ctx.errorTarget, null);
  assert.equal(windows.activeView(), entry.view);
  assert.equal(ctx.mainWindow.children.includes(entry.view), true);
  assert.equal(ctx.mainWindow.children.includes(ctx.errorView), false);
});

test("a root commit while the error page is showing restores the root view", () => {
  const { windows, ctx } = makeWindows();
  windows.createWindow();
  ctx.rootOrigin = "https://root.example";
  ctx.rootView = windows.createView("https://root.example/", null, "root");
  ctx.rootActive = true;
  ctx.activeKey = null;
  ctx.attach(ctx.rootView);
  ctx.rootView.webContents.emit(
    "did-fail-load",
    {},
    -105,
    "ERR_NAME_NOT_RESOLVED",
    "https://root.example/login",
    true,
  );
  assert.equal(windows.activeView(), ctx.errorView);
  assert.deepEqual(ctx.errorTarget, { kind: "root" });

  ctx.rootView.webContents.emit("did-navigate", {}, "https://root.example/account");

  assert.equal(ctx.rootLoadError, null);
  assert.equal(ctx.errorTarget, null);
  assert.equal(windows.activeView(), ctx.rootView);
  assert.equal(ctx.mainWindow.children.includes(ctx.rootView), true);
  assert.equal(ctx.mainWindow.children.includes(ctx.errorView), false);
});

test("retrying a failed Space keeps the error page until the page commits", async () => {
  const { windows, ctx } = makeWindows();
  ctx.model = {
    remotes: [{ url: "https://down.example/", addressMode: "subdomain" }],
    keepRunningNoticeSeen: false,
  };
  windows.createWindow();
  const entry = spaceEntry("https://down.example");
  entry.view = windows.createView(entry.url, entry, "space", null);
  ctx.spaces.set(entry.key, entry);
  ctx.activeKey = entry.key;
  ctx.attach(entry.view);
  failSpace(entry);
  assert.equal(windows.activeView(), ctx.errorView);

  let finish;
  entry.view.webContents.loadURL = (url) => {
    entry.view.webContents.loads.push(url);
    return new Promise((resolve) => {
      finish = resolve;
    });
  };
  const retrying = windows.showSpace(entry.key);
  assert.deepEqual(entry.view.webContents.loads, [entry.url]);
  assert.equal(windows.activeView(), ctx.errorView, "the error page stays while retrying");
  assert.equal(ctx.mainWindow.children.includes(ctx.errorView), true);
  assert.equal(ctx.mainWindow.children.includes(entry.view), false);
  assert.deepEqual(ctx.errorTarget, { kind: "space", key: entry.key });

  finish();
  await retrying;

  assert.equal(ctx.errorTarget, null);
  assert.equal(windows.activeView(), entry.view);
  assert.equal(ctx.mainWindow.children.includes(entry.view), true);
  assert.equal(ctx.mainWindow.children.includes(ctx.errorView), false);
});

test("a failed retry keeps the error page in place", async () => {
  const { windows, ctx } = makeWindows();
  ctx.model = {
    remotes: [{ url: "https://down.example/", addressMode: "subdomain" }],
    keepRunningNoticeSeen: false,
  };
  windows.createWindow();
  const entry = spaceEntry("https://down.example");
  entry.view = windows.createView(entry.url, entry, "space", null);
  ctx.spaces.set(entry.key, entry);
  ctx.activeKey = entry.key;
  ctx.attach(entry.view);
  failSpace(entry);
  const errorLoads = ctx.errorView.webContents.loads.length;
  entry.view.webContents.loadURL = async (url) => {
    entry.view.webContents.loads.push(url);
    entry.view.webContents.emit("did-fail-load", {}, -102, "ERR_CONNECTION_REFUSED", url, true);
    throw new Error("ERR_CONNECTION_REFUSED");
  };

  await windows.showSpace(entry.key);

  assert.deepEqual(entry.loadError, { failedUrl: entry.url });
  assert.deepEqual(ctx.errorTarget, { kind: "space", key: entry.key });
  assert.equal(windows.activeView(), ctx.errorView);
  assert.equal(ctx.mainWindow.children.includes(ctx.errorView), true);
  assert.equal(ctx.mainWindow.children.includes(entry.view), false);
  assert.equal(ctx.errorView.webContents.loads.length, errorLoads);
});

test("retrying a failed root keeps the error page until the page commits", async () => {
  const { windows, ctx } = makeWindows();
  windows.createWindow();
  ctx.rootOrigin = "https://root.example";
  ctx.rootView = windows.createView("https://root.example/", null, "root");
  ctx.rootActive = true;
  ctx.activeKey = null;
  ctx.attach(ctx.rootView);
  ctx.rootView.webContents.emit(
    "did-fail-load",
    {},
    -105,
    "ERR_NAME_NOT_RESOLVED",
    "https://root.example/login",
    true,
  );
  assert.equal(windows.activeView(), ctx.errorView);

  let finish;
  ctx.rootView.webContents.loadURL = (url) => {
    ctx.rootView.webContents.loads.push(url);
    return new Promise((resolve) => {
      finish = resolve;
    });
  };
  const retrying = windows.openRoot("https://root.example", "https://root.example/login", null, {
    rememberRoot: false,
  });
  assert.equal(windows.activeView(), ctx.errorView, "the error page stays while retrying");
  assert.equal(ctx.mainWindow.children.includes(ctx.errorView), true);
  assert.deepEqual(ctx.errorTarget, { kind: "root" });

  finish();
  await retrying;

  assert.equal(ctx.rootLoadError, null);
  assert.equal(ctx.errorTarget, null);
  assert.equal(windows.activeView(), ctx.rootView);
  assert.equal(ctx.mainWindow.children.includes(ctx.rootView), true);
  assert.equal(ctx.mainWindow.children.includes(ctx.errorView), false);
});

test("createView passes --neha-local-space only for the bundled Local Space", () => {
  const { windows } = makeWindows();
  const localEntry = { key: selection.LOCAL_KEY, url: "http://127.0.0.1:7612/" };
  const remoteEntry = { key: "https://acme.example", url: "https://acme.example/" };

  const localView = windows.createView(localEntry.url, localEntry);
  assert.deepEqual(localView.options.webPreferences.additionalArguments, [
    "--neha-space",
    "--neha-local-space",
  ]);

  const remoteView = windows.createView(remoteEntry.url, remoteEntry, "space", null);
  assert.deepEqual(remoteView.options.webPreferences.additionalArguments, ["--neha-space"]);

  const rootView = windows.createView("https://example.com/", null, "root");
  assert.deepEqual(rootView.options.webPreferences.additionalArguments, ["--neha-root"]);

  const trustedView = windows.createView("neha://ui/desktop.html");
  assert.deepEqual(trustedView.options.webPreferences.additionalArguments, []);
});

test("Space views allow hidden-window voice autoplay and relax throttling only for a live call", () => {
  const { windows, ctx } = makeWindows();
  windows.createWindow();
  const entry = spaceEntry("https://voice.example");
  entry.view = windows.createView(entry.url, entry, "space", null);
  ctx.spaces.set(entry.key, entry);
  const other = spaceEntry("https://other.example");
  other.view = windows.createView(other.url, other, "space", null);
  ctx.spaces.set(other.key, other);
  const rootView = windows.createView("https://root.example/", null, "root");
  const trustedView = windows.createView("neha://ui/desktop.html");
  const foreignView = windows.createView("https://foreign.example/", null, "foreign");

  // Only a Space page may start a voice call without a user gesture on that
  // page; every other page kind keeps Electron's default.
  for (const spaceView of [entry.view, other.view]) {
    assert.equal(spaceView.options.webPreferences.autoplayPolicy, "no-user-gesture-required");
  }
  for (const nonSpaceView of [rootView, trustedView, foreignView]) {
    assert.equal("autoplayPolicy" in nonSpaceView.options.webPreferences, false);
  }

  // Only the Space holding the call stops being throttled; the other Space,
  // root, trusted, and foreign views stay untouched.
  assert.equal(windows.setSpaceVoiceActive(entry.key, true), true);
  assert.deepEqual(entry.view.webContents.backgroundThrottling, [false]);
  assert.deepEqual(other.view.webContents.backgroundThrottling, []);
  assert.deepEqual(rootView.webContents.backgroundThrottling, []);
  assert.deepEqual(trustedView.webContents.backgroundThrottling, []);
  assert.deepEqual(foreignView.webContents.backgroundThrottling, []);

  // Repeated snapshots are no-ops; ending the call restores Electron's default
  // exactly once.
  assert.equal(windows.setSpaceVoiceActive(entry.key, true), true);
  assert.deepEqual(entry.view.webContents.backgroundThrottling, [false]);
  assert.equal(windows.setSpaceVoiceActive(entry.key, false), true);
  assert.deepEqual(entry.view.webContents.backgroundThrottling, [false, true]);
  assert.equal(windows.setSpaceVoiceActive(entry.key, false), true);
  assert.deepEqual(entry.view.webContents.backgroundThrottling, [false, true]);

  // A missing or destroyed view is a safe no-op.
  assert.equal(windows.setSpaceVoiceActive("https://missing.example", true), false);
  entry.view.webContents.isDestroyed = () => true;
  assert.equal(windows.setSpaceVoiceActive(entry.key, true), false);
});

test("createView forgets companion snapshots on Space navigation, load failure, crash, and destroy with ownership guard", () => {
  const { windows, ctx } = makeWindows();
  windows.createWindow();
  const events = [];
  ctx.forgetCompanionSnapshot = (key) => events.push(`forget:${key}`);
  const originalNotePage = ctx.notePage;
  ctx.notePage = (entry, url) => {
    events.push(`notePage:${entry.key}`);
    return originalNotePage(entry, url);
  };

  const entry = spaceEntry("https://voice.example");
  entry.view = windows.createView(entry.url, entry, "space", null);
  ctx.spaces.set(entry.key, entry);

  // In-page navigation preserves the running page and its snapshot.
  entry.view.webContents.emit("did-navigate-in-page", {}, "https://voice.example/chat/1", true);
  assert.deepEqual(events, [`notePage:${entry.key}`]);

  // Full document navigation forgets the snapshot before noting the new page.
  events.length = 0;
  entry.view.webContents.emit("did-navigate", {}, "https://voice.example/");
  assert.deepEqual(events, [`forget:${entry.key}`, `notePage:${entry.key}`]);

  // Subframe failures and ERR_ABORTED (-3) leave the snapshot intact; main-frame failures forget it.
  events.length = 0;
  entry.view.webContents.emit("did-fail-load", {}, -105, "ERR_NAME_NOT_RESOLVED", entry.url, false);
  entry.view.webContents.emit("did-fail-load", {}, -3, "ERR_ABORTED", entry.url, true);
  assert.deepEqual(events, []);
  entry.view.webContents.emit("did-fail-load", {}, -105, "ERR_NAME_NOT_RESOLVED", entry.url, true);
  assert.deepEqual(events, [`forget:${entry.key}`]);

  // Renderer crash and destroy forget the snapshot while this entry owns the key.
  events.length = 0;
  entry.view.webContents.emit("render-process-gone", {}, { reason: "crashed" });
  entry.view.webContents.emit("destroyed");
  assert.deepEqual(events, [`forget:${entry.key}`, `forget:${entry.key}`]);

  // Once a newer entry owns the same key, stale teardown events from the old view do not clear it.
  const replacement = spaceEntry("https://voice.example");
  ctx.spaces.set(entry.key, replacement);
  events.length = 0;
  entry.view.webContents.emit("render-process-gone", {}, { reason: "crashed" });
  entry.view.webContents.emit("destroyed");
  assert.deepEqual(events, []);

  // When the Space has already been removed from ctx.spaces, teardown still forgets any leftover snapshot.
  ctx.spaces.delete(entry.key);
  entry.view.webContents.emit("destroyed");
  assert.deepEqual(events, [`forget:${entry.key}`]);
});

test("rekeySpace and settleEntry rekey resident entries and delegate controller rekeying through ctx.rekeyController", () => {
  const { windows, ctx } = makeWindows();
  const rekeyedControllers = [];
  ctx.rekeyController = (fromKey, toKey) => {
    rekeyedControllers.push([fromKey, toKey]);
    return null;
  };
  ctx.rekeySpace = windows.rekeySpace;
  ctx.settleEntry = windows.settleEntry;
  ctx.writeModel = (next) => {
    ctx.model = next;
    return next;
  };

  const oldKey = "http://old.example:7337";
  const nextUrl = "https://settled.example/";
  const nextKey = "https://settled.example";
  const entry = spaceEntry(oldKey);
  ctx.spaces.set(oldKey, entry);
  ctx.activeKey = oldKey;
  ctx.model = {
    local: null,
    remotes: [{ url: `${oldKey}/` }],
    last: oldKey,
    roots: [],
  };

  // rekeySpace returns null for an unknown key and moves an existing resident entry.
  assert.equal(windows.rekeySpace("https://missing.example", nextKey), null);

  windows.settleEntry(entry, nextUrl);

  assert.deepEqual(rekeyedControllers, [[oldKey, nextKey]]);
  assert.equal(ctx.spaces.has(oldKey), false);
  assert.equal(ctx.spaces.get(nextKey), entry);
  assert.equal(entry.key, nextKey);
  assert.equal(entry.url, nextUrl);
  assert.equal(ctx.activeKey, nextKey);
  assert.equal(ctx.model.last, nextKey);
});
