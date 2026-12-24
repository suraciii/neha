const assert = require("node:assert/strict");
const { EventEmitter } = require("node:events");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const { test } = require("node:test");
const vm = require("node:vm");

const { exposeMain } = require("./support/main-harness");

const { buildMenuTemplate } = require("../src/menu");
const {
  hidesOnClose,
  keepsRunningOnClose,
  quitsWhenAllWindowsClosed,
} = require("../src/lifecycle");

const noop = () => {};
const FORBIDDEN_EN = /stop|start|reconnect|connect this computer/i;
const FORBIDDEN_ZH = /停止|启动|重新连接|连接这台电脑/;

/** Every label in a menu template, including nested submenus. */
function labels(menu) {
  const found = [];
  for (const item of menu ?? []) {
    if (typeof item.label === "string") found.push(item.label);
    if (item.submenu) found.push(...labels(item.submenu));
  }
  return found;
}

function assertNoRemovedActions(menu, forbidden = FORBIDDEN_EN) {
  for (const label of labels(menu)) {
    assert.equal(forbidden.test(label), false, `unexpected menu action: ${label}`);
  }
}

function menuState(overrides = {}) {
  return {
    platform: "darwin",
    driverLabels: {
      installing: "Installing app control driver…",
      installed: "App control driver installed",
      unavailable: "App control driver unavailable",
    },
    rootItem: { label: "Your Spaces", click: noop },
    spaceItems: [
      { label: "This computer", type: "radio", checked: true, click: noop },
      { label: "Acme (2)", type: "radio", checked: false, click: noop },
    ],
    computerStatus: "Online",
    onOpenSpaces: noop,
    onAddSpace: noop,
    onOpenLogsFolder: noop,
    onRetryDriver: noop,
    onQuitOnClose: noop,
    ...overrides,
  };
}

test("macOS has one application menu and the native top-level menus", () => {
  const menu = buildMenuTemplate(menuState());
  assert.deepEqual(
    menu.map((item) => item.label ?? item.role),
    ["Neha", "Spaces", "Local Computer", "Remote Access", "editMenu", "Window"],
  );
  assert.equal(menu.filter((item) => item.label === "Neha").length, 1);
  assert.equal(
    menu.some((item) => item.role === "appMenu"),
    false,
  );

  const app = menu[0].submenu;
  assert.deepEqual(
    app.map((item) => item.label ?? item.type),
    [
      "About Neha",
      "Quit when window closes",
      "Open Logs Folder",
      "separator",
      "Services",
      "Hide Neha",
      "Hide Others",
      "Show All",
      "separator",
      "Quit Neha",
    ],
  );
  assert.equal(app[0].role, "about");
  assert.equal(app[1].type, "checkbox");
  assert.equal(app[1].checked, false);
  assert.equal(app[4].role, "services");
  assert.equal(app[5].role, "hide");
  assert.equal(app[6].role, "hideOthers");
  assert.equal(app[7].role, "unhide");
  assert.equal(app[9].role, "quit");

  const window = menu[5];
  assert.equal(window.role, "window");
  assert.deepEqual(
    window.submenu.map((item) => item.label ?? item.role ?? item.type),
    ["minimize", "close", "zoom", "separator", "front"],
  );
  assert.equal(window.submenu[1].accelerator, "CommandOrControl+W");
});

test("macOS puts Spaces and the read-only Local Computer menu in their own menus", () => {
  let checked;
  const menu = buildMenuTemplate(
    menuState({
      quitOnClose: true,
      onQuitOnClose: (value) => (checked = value),
    }),
  );
  const app = menu[0].submenu;
  const preference = app.find((item) => item.label === "Quit when window closes");
  assert.equal(preference.checked, true);
  preference.click({ checked: false });
  assert.equal(checked, false);
  assert.equal(
    app.some((item) => item.label === "Settings"),
    false,
  );

  const spaces = menu[1].submenu;
  assert.equal(spaces[0].label, "Spaces…");
  assert.equal(spaces[0].accelerator, "CommandOrControl+Shift+K");
  assert.equal(spaces[1].label, "Your Spaces");
  assert.deepEqual(
    spaces.filter((item) => item.type === "radio").map((item) => [item.label, item.checked]),
    [
      ["This computer", true],
      ["Acme (2)", false],
    ],
  );
  assert.equal(spaces.at(-1).label, "Add a Space…");

  const local = menu[2];
  assert.equal(local.label, "Local Computer");
  assert.deepEqual(
    local.submenu.map((item) => [item.label, item.enabled]),
    [["Online", false]],
  );
  assert.equal(local.submenu[0].click, undefined);
  assertNoRemovedActions(menu);

  const remote = menu[3];
  assert.equal(remote.label, "Remote Access");
  assert.deepEqual(
    remote.submenu.map((item) => [item.label, item.enabled]),
    [
      ["Remote Access: Off", false],
      ["Remote Access Settings…", undefined],
    ],
  );
});

test("macOS shows driver Settings only while a driver state exists", () => {
  let retried = false;
  const menu = buildMenuTemplate(
    menuState({
      driverState: "unavailable",
      onRetryDriver: () => (retried = true),
    }),
  );
  const settings = menu[0].submenu.find((item) => item.label === "Settings");
  assert.ok(settings);
  assert.deepEqual(
    settings.submenu.map((item) => [item.label, item.enabled]),
    [
      ["App control driver unavailable", false],
      ["Retry driver installation", undefined],
    ],
  );
  settings.submenu[1].click();
  assert.equal(retried, true);
});

test("the Local Computer menu shows read-only status for the active Space and the aggregate", () => {
  const menu = buildMenuTemplate(
    menuState({
      computerStatus: "Controlled remotely",
      showComputerSummary: true,
      activeComputer: {
        key: "https://acme.example.com",
        label: "Acme",
        status: "Being watched remotely",
        canConnect: false,
        canStart: false,
        canStop: true,
        inUse: true,
      },
      // Legacy stop/connect inputs are ignored: the menu only renders state.
      computerStops: [
        { key: "https://acme.example.com", label: "Acme", click: noop },
        { key: "https://studio.example.com", label: "Studio", click: noop },
      ],
      canStopComputer: true,
      canStopAllComputers: true,
      onConnectLocalComputer: noop,
      onStartLocalComputer: noop,
      onStopLocalComputer: noop,
      onStopAllLocalComputers: noop,
    }),
  );
  const local = menu.find((item) => item.label === "Local Computer");
  assert.deepEqual(
    local.submenu.map((item) => [item.label ?? item.type, item.enabled]),
    [
      ["Being watched remotely", false],
      ["All Spaces: Controlled remotely", false],
    ],
  );
  for (const item of local.submenu) {
    assert.equal(item.click, undefined, "read-only status lines have no action");
  }
  assertNoRemovedActions(menu);
});

test("the Local Computer menu has no Start, Stop, Reconnect, or Connect action for any controller state", () => {
  const states = [
    { status: "Offline", canConnect: true, canStart: false, canStop: false },
    { status: "Offline", canConnect: false, canStart: true, canStop: false },
    { status: "Online", canConnect: false, canStart: false, canStop: true },
    { status: "In use by Acme", canConnect: true, canStart: true, canStop: true },
  ];
  for (const state of states) {
    let actionCalls = 0;
    const menu = buildMenuTemplate(
      menuState({
        computerStatus: state.status,
        activeComputer: {
          key: "https://acme.example.com",
          label: "Acme",
          ...state,
        },
        canStopComputer: true,
        computerStops: [
          { key: "https://acme.example.com", label: "Acme", click: () => actionCalls++ },
        ],
        onConnectLocalComputer: () => actionCalls++,
        onStartLocalComputer: () => actionCalls++,
        onStopLocalComputer: () => actionCalls++,
        onStopAllLocalComputers: () => actionCalls++,
      }),
    );
    const local = menu.find((item) => item.label === "Local Computer");
    assert.deepEqual(
      local.submenu.map((item) => [item.label, item.enabled]),
      [[state.status, false]],
      JSON.stringify(state),
    );
    assert.equal(actionCalls, 0);
    assertNoRemovedActions(menu);
  }
});

test("the Local Computer menu offers Open Local Space in Browser only with a saved Local Space", () => {
  let opened = 0;
  const menu = buildMenuTemplate(
    menuState({
      remoteAccess: { enabled: false, port: 7337, hasLocalSpace: true },
      onOpenInBrowser: () => opened++,
    }),
  );
  const local = menu.find((item) => item.label === "Local Computer");
  const item = local.submenu.find((entry) => entry.label === "Open Local Space in Browser");
  assert.ok(item);
  assert.notEqual(item.enabled, false);
  item.click();
  assert.equal(opened, 1);
  assertNoRemovedActions(menu);

  const without = buildMenuTemplate(
    menuState({
      remoteAccess: { enabled: false, port: 7337, hasLocalSpace: false },
    }),
  );
  const localWithout = without.find((entry) => entry.label === "Local Computer");
  assert.equal(
    localWithout.submenu.some((entry) => entry.label === "Open Local Space in Browser"),
    false,
  );
});

test("macOS shows the updater controls in the app menu and a ready update menu", () => {
  const menu = buildMenuTemplate(
    menuState({
      updateItems: [
        { label: "Neha v1.2.3", enabled: false },
        { label: "Check for Updates…", click: noop },
      ],
      updateAvailableItems: [
        {
          label: "Update Available",
          submenu: [{ label: "Restart to Update to v1.3.0", click: noop }],
        },
      ],
    }),
  );
  const app = menu[0].submenu;
  assert.deepEqual(
    app.slice(3, 5).map((item) => item.label),
    ["Neha v1.2.3", "Check for Updates…"],
  );
  assert.equal(menu.at(-1).label, "Update Available");
});

test("non-macOS keeps the Neha, Local Computer, Edit structure and Windows offers Quit on close", () => {
  const trayPlatform = (platform) => platform === "darwin" || platform === "win32";
  for (const platform of ["linux", "win32"]) {
    const menu = buildMenuTemplate(menuState({ platform }));
    assert.deepEqual(
      menu.map((item) => item.label ?? item.role),
      ["Neha", "Local Computer", "editMenu"],
    );
    assert.equal(
      menu.some((item) => item.role === "windowMenu"),
      false,
    );
    assert.deepEqual(
      menu[0].submenu.map((item) => item.label ?? item.role ?? item.type),
      [
        "Spaces…",
        "Your Spaces",
        "separator",
        "This computer",
        "Acme (2)",
        "separator",
        "Add a Space…",
        "separator",
        "Remote Access",
        ...(trayPlatform(platform) ? ["Quit when window closes"] : []),
        "Open Logs Folder",
        "separator",
        "Quit Neha",
      ],
    );
    assert.equal(menu[0].submenu.at(-1).role, "quit");
    assert.deepEqual(
      menu[1].submenu.map((item) => [item.label, item.enabled]),
      [["Online", false]],
    );
    assertNoRemovedActions(menu);
  }
});

test("Windows offers the Quit when window closes checkbox and Linux does not", () => {
  let linuxChecks = 0;
  const linux = buildMenuTemplate(
    menuState({
      platform: "linux",
      quitOnClose: false,
      onQuitOnClose: () => (linuxChecks += 1),
    }),
  );
  assert.equal(
    linux[0].submenu.some((item) => item.label === "Quit when window closes"),
    false,
  );

  let checked;
  const winMenu = buildMenuTemplate(
    menuState({
      platform: "win32",
      quitOnClose: true,
      onQuitOnClose: (value) => (checked = value),
    }),
  );
  const preference = winMenu[0].submenu.find((item) => item.label === "Quit when window closes");
  assert.equal(preference.type, "checkbox");
  assert.equal(preference.checked, true);
  preference.click({ checked: false });
  assert.equal(checked, false);
  assert.equal(linuxChecks, 0);

  const winDefault = buildMenuTemplate(menuState({ platform: "win32" }));
  assert.equal(
    winDefault[0].submenu.find((item) => item.label === "Quit when window closes").checked,
    false,
  );
});

test("both platforms show Remote Access status and only actionable items", () => {
  const calls = { settings: 0, phone: 0, off: 0 };
  const menu = buildMenuTemplate(
    menuState({
      remoteAccess: { enabled: true, port: 7337 },
      onRemoteAccessSettings: () => calls.settings++,
      onConnectPhone: () => calls.phone++,
      onTurnOffRemoteAccess: () => calls.off++,
    }),
  );
  const remote = menu.find((item) => item.label === "Remote Access");
  assert.ok(remote);
  assert.deepEqual(
    remote.submenu.map((item) => [item.label ?? item.type, item.enabled]),
    [
      ["Remote Access: On (127.0.0.1:7337)", false],
      ["Connect Phone…", undefined],
      ["Remote Access Settings…", undefined],
      ["separator", undefined],
      ["Turn Off Remote Access", undefined],
    ],
  );
  remote.submenu[1].click();
  remote.submenu[2].click();
  remote.submenu[4].click();
  assert.deepEqual(calls, { settings: 1, phone: 1, off: 1 });

  // The same menu works from the app menu on Windows and Linux.
  const linux = buildMenuTemplate(menuState({ platform: "linux" }));
  const remoteOff = linux[0].submenu.find((item) => item.label === "Remote Access");
  assert.deepEqual(
    remoteOff.submenu.map((item) => [item.label, item.enabled]),
    [
      ["Remote Access: Off", false],
      ["Remote Access Settings…", undefined],
    ],
  );
});

test("the application menu disables Connect Phone while the relay is not connected", () => {
  for (const relayStatus of ["auth_failed", "disconnected"]) {
    const menu = buildMenuTemplate(
      menuState({
        remoteAccess: { enabled: true, mode: "relay", relayStatus, hasLocalSpace: true },
      }),
    );
    const remote = menu.find((item) => item.label === "Remote Access");
    const phone = remote.submenu.find((item) => item.label === "Connect Phone…");
    assert.ok(phone);
    assert.equal(phone.enabled, false, relayStatus);
  }
  const connected = buildMenuTemplate(
    menuState({
      remoteAccess: { enabled: true, mode: "relay", relayStatus: "connected", hasLocalSpace: true },
    }),
  );
  const connectedPhone = connected
    .find((item) => item.label === "Remote Access")
    .submenu.find((item) => item.label === "Connect Phone…");
  assert.equal(connectedPhone.enabled, undefined);
});

test("buildMenuTemplate localizes labels for zh-CN", () => {
  const menu = buildMenuTemplate(
    menuState({
      locale: "zh-CN",
      driverLabels: null,
      computerStatus: "Online (2 Spaces)",
      canStopComputer: false,
      remoteAccess: { enabled: true, port: 7337, hasLocalSpace: true },
    }),
  );
  assert.deepEqual(
    menu.map((item) => item.label ?? item.role),
    ["Neha", "Space", "本地电脑", "远程访问", "editMenu", "窗口"],
  );
  assert.equal(menu[0].submenu[0].label, "关于 Neha");
  assert.equal(menu[0].submenu[1].label, "关闭窗口时退出");
  assert.deepEqual(
    menu[2].submenu.map((item) => [item.label ?? item.type, item.enabled]),
    [
      ["在线（2 个 Space）", false],
      ["separator", undefined],
      ["在浏览器中打开", undefined],
    ],
  );
  assert.deepEqual(
    menu[3].submenu.map((item) => item.label ?? item.type),
    [
      "远程访问：已开启 (127.0.0.1:7337)",
      "连接手机…",
      "远程访问设置…",
      "separator",
      "关闭远程访问",
    ],
  );
  assertNoRemovedActions(menu, FORBIDDEN_ZH);

  const winMenu = buildMenuTemplate(
    menuState({ platform: "win32", locale: "zh-CN", driverLabels: null }),
  );
  assert.equal(winMenu[0].submenu.at(-1).label, "退出 Neha");
  assert.equal(winMenu[0].submenu.at(-1).role, "quit");
  assert.equal(winMenu[0].submenu.find((item) => item.label === "关闭窗口时退出").type, "checkbox");
  const linuxMenu = buildMenuTemplate(
    menuState({ platform: "linux", locale: "zh-CN", driverLabels: null }),
  );
  assert.equal(
    linuxMenu[0].submenu.some((item) => item.label === "关闭窗口时退出"),
    false,
  );
  assertNoRemovedActions(winMenu, FORBIDDEN_ZH);
  assertNoRemovedActions(linuxMenu, FORBIDDEN_ZH);
});

test("buildMenuTemplate includes localized Reload and Clear Cache and Reload items", () => {
  let reloaded = 0;
  let cleared = 0;
  const enMac = buildMenuTemplate(
    menuState({
      platform: "darwin",
      locale: "en-US",
      onReload: () => {
        reloaded += 1;
      },
      onClearCacheAndReload: () => {
        cleared += 1;
      },
    }),
  );
  const macSpaces = enMac[1].submenu;
  const reloadItem = macSpaces.find((item) => item.label === "Reload");
  const clearItem = macSpaces.find((item) => item.label === "Clear Cache and Reload");
  assert.equal(reloadItem.accelerator, "CommandOrControl+R");
  assert.equal(clearItem.accelerator, "CommandOrControl+Shift+R");
  reloadItem.click();
  clearItem.click();
  assert.equal(reloaded, 1);
  assert.equal(cleared, 1);

  const zhWin = buildMenuTemplate(
    menuState({
      platform: "win32",
      locale: "zh-CN",
      driverLabels: null,
      onReload: noop,
      onClearCacheAndReload: noop,
    }),
  );
  assert.equal(
    zhWin[0].submenu.find((item) => item.label === "重新加载").accelerator,
    "CommandOrControl+R",
  );
  assert.equal(
    zhWin[0].submenu.find((item) => item.label === "清除缓存并重新加载").accelerator,
    "CommandOrControl+Shift+R",
  );
});

test("window close and all-windows-closed rules cover their truth tables", () => {
  const trayPlatform = (platform) => platform === "darwin" || platform === "win32";
  for (const platform of ["darwin", "linux", "win32"]) {
    for (const capture of [false, true]) {
      for (const quitOnClose of [undefined, false, true]) {
        assert.equal(
          keepsRunningOnClose({ platform, quitOnClose, capture }),
          trayPlatform(platform) && quitOnClose !== true && !capture,
          JSON.stringify({ platform, quitOnClose, capture }),
        );
      }
    }
    for (const quitting of [undefined, false, true]) {
      for (const quitOnClose of [undefined, false, true]) {
        for (const capture of [false, true]) {
          assert.equal(
            hidesOnClose({ platform, quitting, quitOnClose, capture }),
            trayPlatform(platform) && !quitting && quitOnClose !== true && !capture,
            JSON.stringify({ platform, quitting, quitOnClose, capture }),
          );
        }
      }
      for (const quitOnClose of [undefined, false, true]) {
        assert.equal(
          quitsWhenAllWindowsClosed({ platform, quitting, quitOnClose }),
          !trayPlatform(platform) || quitOnClose === true || quitting === true,
          JSON.stringify({ platform, quitting, quitOnClose }),
        );
      }
    }
  }
});

test("the Electron shell hides, restores, recreates, and cleans up its tray", async (t) => {
  const userData = fs.mkdtempSync(path.join(os.tmpdir(), "neha-macos-shell-"));
  t.after(() => fs.rmSync(userData, { recursive: true, force: true }));
  const app = new EventEmitter();
  const windows = [];
  const createdViews = [];
  const trays = [];
  const dialogs = [];
  let quitCalls = 0;
  const focusCalls = [];
  let appMenu = [];
  Object.assign(app, {
    isPackaged: false,
    requestSingleInstanceLock: () => true,
    getLocale: () => "en-US",
    getPreferredSystemLanguages: () => ["en-US"],
    // biome-ignore lint/suspicious/noThenProperty: test fake mirrors Electron's thenable whenReady.
    whenReady: () => ({ then: () => ({ catch() {} }) }),
    getPath: () => userData,
    focus: (options) => focusCalls.push(options),
    quit: () => quitCalls++,
  });
  class BrowserWindow extends EventEmitter {
    constructor() {
      super();
      this.hidden = false;
      this.destroyed = false;
      this.focused = false;
      this.title = "";
      this.children = [];
      this.contentView = {
        addChildView: (view) => this.children.push(view),
        removeChildView: (view) => {
          const index = this.children.indexOf(view);
          if (index >= 0) this.children.splice(index, 1);
        },
      };
      windows.push(this);
    }
    hide() {
      this.hidden = true;
    }
    show() {
      this.hidden = false;
    }
    focus() {
      this.focused = true;
    }
    isMinimized() {
      return false;
    }
    restore() {}
    isDestroyed() {
      return this.destroyed;
    }
    getContentSize() {
      return [1200, 800];
    }
    setTitle(title) {
      this.title = title;
    }
  }
  class WebContentsView {
    constructor() {
      this.bounds = [];
      this.loadedUrls = [];
      this.destroyed = false;
      this.webContents = {
        setWindowOpenHandler() {},
        on() {},
        loadURL: (url) => {
          this.loadedUrls.push(url);
          return Promise.resolve();
        },
        isDestroyed: () => this.destroyed,
      };
      createdViews.push(this);
    }
    setBounds(rect) {
      this.bounds.push(rect);
    }
  }
  class Tray {
    constructor(iconPath) {
      this.iconPath = iconPath;
      this.destroyCalls = 0;
      trays.push(this);
    }
    setToolTip() {}
    setContextMenu() {}
    destroy() {
      this.destroyCalls++;
    }
  }
  const electron = {
    app,
    BrowserWindow,
    WebContentsView,
    dialog: {
      showMessageBox: async (...args) => {
        const parent = args.length > 1 ? args[0] : null;
        dialogs.push({ args, parentHiddenAtCall: parent ? parent.hidden : null });
        return { response: 0 };
      },
      showErrorBox() {},
    },
    Tray,
    Menu: {
      buildFromTemplate: (template) => template,
      setApplicationMenu: (template) => (appMenu = template),
    },
    session: {
      defaultSession: {
        setPermissionRequestHandler() {},
        setPermissionCheckHandler() {},
      },
    },
    systemPreferences: { askForMediaAccess: async () => true },
    protocol: { registerSchemesAsPrivileged() {} },
  };
  const src = path.join(__dirname, "../src");
  const context = vm.createContext({
    __nehaTestBridge: {},
    __dirname: src,
    console: { error() {} },
    process: {
      env: {
        NEHA_DESKTOP_FLAVOR: "stable",
        NEHA_DESKTOP_HOME: userData,
        NEHA_BIN: path.join(__dirname, "support", "fake-neha.js"),
      },
      platform: "darwin",
      stdout: { write() {} },
      stderr: { write() {} },
    },
    URL,
    Response,
    AbortSignal,
    TextDecoder,
    setTimeout,
    clearTimeout,
    require(name) {
      if (name === "electron") return electron;
      if (name === "./logs") {
        return {
          configure: () => ({ info() {}, scope: () => ({ error() {} }) }),
          redactText: String,
        };
      }
      return require(name.startsWith("./") ? path.join(src, name) : name);
    },
  });
  vm.runInContext(fs.readFileSync(path.join(src, "main.js"), "utf8"), context);
  exposeMain(context);
  vm.runInContext("createWindow(); installTray();", context);

  const first = windows[0];
  let prevented = false;
  first.emit("close", { preventDefault: () => (prevented = true) });
  assert.equal(prevented, true);
  assert.equal(first.hidden, true);
  assert.equal(trays.length, 1);
  assert.equal(trays[0].iconPath, path.join(src, "../build/trayTemplate.png"));

  app.emit("activate");
  assert.equal(first.hidden, false);
  assert.equal(first.focused, true);
  assert.equal(focusCalls.at(-1)?.steal, true);
  app.emit("window-all-closed");
  assert.equal(quitCalls, 0);

  // Clicking an updater menu item while the window is hidden on macOS must
  // bring the window forward before attaching a sheet dialog.
  first.emit("close", { preventDefault() {} });
  assert.equal(first.hidden, true);
  let releaseNotesOpened = 0;
  let confirmedInstallCalls = 0;
  let nextCheckResult = { ok: true, status: "upToDate" };
  context.__fakeUpdater = {
    getState: () => ({
      status: "ready",
      currentVersion: "1.0.0",
      availableVersion: "1.1.0",
      progress: 100,
    }),
    check: async () => nextCheckResult,
    openReleaseNotes: async () => {
      releaseNotesOpened += 1;
    },
    install: async ({ confirmed = false } = {}) => {
      if (confirmed) {
        confirmedInstallCalls += 1;
        return { ok: true };
      }
      return { ok: false, confirmationRequired: true, remoteSession: false };
    },
    stop() {},
    consumeLibraryQuit() {
      return { fromLibrary: false, failed: false };
    },
  };
  vm.runInContext("desktopUpdater = __fakeUpdater; installMenu();", context);
  await vm.runInContext("checkForUpdateFromMenu()", context);
  assert.equal(dialogs.at(-1).args[0], first);
  assert.equal(
    dialogs.at(-1).parentHiddenAtCall,
    false,
    "manual update check restores a hidden window before showing a dialog",
  );

  first.emit("close", { preventDefault() {} });
  assert.equal(first.hidden, true);
  await vm.runInContext("installUpdateFromMenu()", context);
  assert.equal(dialogs.at(-1).args[0], first);
  assert.equal(
    dialogs.at(-1).parentHiddenAtCall,
    false,
    "update restart confirmation restores a hidden window before showing a dialog",
  );
  assert.equal(appMenu.at(-1).label, "Update Available");

  // With a destroyed window, a message dialog falls back to the 1-arg overload
  // instead of recreating a window behind the caller's back.
  first.destroyed = true;
  await vm.runInContext("checkForUpdateFromMenu()", context);
  assert.equal(dialogs.at(-1).args.length, 1);
  assert.equal(windows.length, 1);

  // Re-activating after window destruction reconciles activeKey/rootActive to
  // the launcher view so layout() sizes it and the window title is not stale.
  const viewBounds = [];
  let viewDestroyed = false;
  const view = {
    setBounds: (rect) => viewBounds.push(rect),
    webContents: { isDestroyed: () => viewDestroyed },
  };
  context.__view = view;
  vm.runInContext("rootActive = true; activeKey = null; launcherView = __view;", context);
  app.emit("activate");
  assert.equal(windows.length, 2);
  assert.equal(windows[1].children.includes(view), true);
  assert.equal(vm.runInContext("rootActive", context), false);
  assert.equal(vm.runInContext("activeKey", context), vm.runInContext("LAUNCHER_KEY", context));
  assert.equal(windows[1].title, "Neha");
  assert.equal(viewBounds.length, 1);
  assert.equal(viewBounds[0].width, 1200);
  assert.equal(viewBounds[0].height, 800);
  windows[1].emit("resize");
  assert.equal(viewBounds.length, 2, "resize keeps laying out the restored launcher view");

  // When both the window and launcher view are destroyed, activate creates a
  // fresh launcher view rather than reattaching a destroyed WebContentsView.
  windows[1].destroyed = true;
  viewDestroyed = true;
  app.emit("activate");
  assert.equal(windows.length, 3);
  assert.equal(createdViews.length, 1);
  assert.equal(windows[2].children.includes(createdViews[0]), true);
  assert.equal(windows[2].children.includes(view), false);
  assert.equal(createdViews[0].bounds.length, 1);
  assert.equal(createdViews[0].loadedUrls[0], "neha://ui/desktop.html");

  vm.runInContext("model = selection.setQuitOnClose(model, true)", context);
  app.emit("window-all-closed");
  assert.equal(quitCalls, 1);

  let firstQuit = false;
  let repeated = false;
  let settled = false;
  app.emit("before-quit", { preventDefault: () => (firstQuit = true) });
  app.emit("before-quit", { preventDefault: () => (repeated = true) });
  assert.equal(firstQuit, true);
  assert.equal(repeated, true, "a repeated Quit during cleanup must not skip teardown");

  // While quitting, updater message dialogs must resolve as cancelled instead
  // of opening a modal box that blocks teardown or triggers side effects.
  const dialogsBeforeQuit = dialogs.length;
  nextCheckResult = { ok: true, supported: false, message: "Nightly build" };
  await vm.runInContext("checkForUpdateFromMenu()", context);
  await vm.runInContext("installUpdateFromMenu()", context);
  assert.equal(dialogs.length, dialogsBeforeQuit);
  assert.equal(releaseNotesOpened, 0);
  assert.equal(confirmedInstallCalls, 0);

  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(quitCalls, 2);
  assert.equal(trays[0].destroyCalls, 0, "the tray leaves on will-quit, not before");
  app.emit("will-quit");
  assert.equal(trays[0].destroyCalls, 1);
  app.emit("before-quit", { preventDefault: () => (settled = true) });
  assert.equal(settled, false, "the exit after cleanup is not prevented");

  // The exit waits for a Space that has not stopped yet, then allows it once
  // the child exits.
  const child = new EventEmitter();
  child.exitCode = null;
  child.signalCode = null;
  const signals = [];
  child.kill = (signal) => signals.push(signal);
  context.__stopChild = child;
  vm.runInContext("server = __stopChild", context);
  let spaceStopped = false;
  const stopping = vm.runInContext("stopSpace()", context).then(() => (spaceStopped = true));
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(spaceStopped, false, "a running Space is not reported stopped early");
  assert.deepEqual(signals, ["SIGTERM"]);
  child.emit("exit", 0, null);
  child.emit("close", 0, null);
  await stopping;
  assert.equal(spaceStopped, true);

  // A failed start and a Quit can stop the same child. The second caller must
  // wait for the first instead of seeing no server and letting the app exit.
  const child2 = new EventEmitter();
  child2.exitCode = null;
  child2.signalCode = null;
  const signals2 = [];
  child2.kill = (signal) => signals2.push(signal);
  context.__stopChild2 = child2;
  vm.runInContext("server = __stopChild2", context);
  let firstStop = false;
  let secondStop = false;
  const stoppingAgain = vm.runInContext("stopSpace()", context).then(() => (firstStop = true));
  const sameStop = vm.runInContext("stopSpace()", context).then(() => (secondStop = true));
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(firstStop, false);
  assert.equal(secondStop, false);
  assert.deepEqual(signals2, ["SIGTERM"], "one child is signalled once");
  child2.emit("exit", 0, null);
  child2.emit("close", 0, null);
  await Promise.all([stoppingAgain, sameStop]);
  assert.equal(firstStop, true);
  assert.equal(secondStop, true);
});
